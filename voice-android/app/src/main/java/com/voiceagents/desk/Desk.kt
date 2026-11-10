package com.voiceagents.desk

import android.content.Context
import android.content.Intent
import androidx.core.content.ContextCompat
import kotlin.math.min
import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.Job
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.delay
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.flow.update
import kotlinx.coroutines.isActive
import kotlinx.coroutines.launch
import okhttp3.Request
import okhttp3.Response
import okhttp3.WebSocket
import okhttp3.WebSocketListener

/**
 * The staff member's desk: one WebSocket to the backend carrying presence,
 * call offers and the state of their own call. No audio: after Accept, the
 * organisation's number rings this phone as an ordinary call.
 */
class Desk(val context: Context, val store: Store) {
    private val scope = CoroutineScope(SupervisorJob() + Dispatchers.Main.immediate)
    private val _state = MutableStateFlow(DeskState())
    val state: StateFlow<DeskState> = _state.asStateFlow()

    private val _hasPhone = MutableStateFlow(true)
    val hasPhone: StateFlow<Boolean> = _hasPhone.asStateFlow()

    @Volatile private var socket: WebSocket? = null
    private var loop: Job? = null

    fun api(): Api = Api(store.server, store.token)

    /** Opens the connection (and keeps reopening it) while signed in. */
    fun start() {
        if (loop?.isActive == true || !store.signedIn) return
        loop = scope.launch {
            var attempt = 0
            while (isActive && store.signedIn) {
                _state.update { it.copy(connection = Connection.CONNECTING) }
                val closed = CompletableDeferred<Unit>()
                try {
                    val (url, hasPhone) = api().ticket()
                    _hasPhone.value = hasPhone
                    val req = Request.Builder().url(Protocol.socketUrl(store.server, url)).build()
                    socket = Api.http.newWebSocket(req, Listener(closed) { attempt = 0 })
                    closed.await()
                } catch (e: ApiException) {
                    _state.update { it.copy(error = e.message) }
                    if (e.status == 401) {
                        signedOut()
                        return@launch
                    }
                } catch (e: Exception) {
                    _state.update { it.copy(error = e.message ?: "Cannot reach the server") }
                }
                socket = null
                _state.update { it.disconnected() }
                attempt += 1
                delay(min(15_000L, 1000L shl min(attempt, 4)))
            }
        }
    }

    fun stop() {
        loop?.cancel()
        loop = null
        socket?.close(1000, "bye")
        socket = null
        _state.value = DeskState()
    }

    fun setOnline(on: Boolean) {
        store.wantOnline = on
        socket?.send(Protocol.online(on))
        val svc = Intent(context, DeskService::class.java)
        if (on) ContextCompat.startForegroundService(context, svc) else context.stopService(svc)
    }

    fun accept() {
        state.value.offer?.let { socket?.send(Protocol.accept(it.offerId)) }
    }

    fun decline() {
        val o = state.value.offer ?: return
        socket?.send(Protocol.decline(o.offerId))
        _state.update { if (it.offer?.offerId == o.offerId) it.copy(offer = null) else it }
    }

    fun clearCall() = _state.update { it.copy(call = null) }

    suspend fun signIn(server: String, username: String, password: String) {
        val clean = server.trim().trimEnd('/')
        val token = Api(clean, null).login(username.trim(), password)
        store.server = clean
        store.username = username.trim()
        store.token = token
        start()
    }

    suspend fun signOut() {
        api().logout()
        signedOut()
    }

    private fun signedOut() {
        store.token = null
        store.wantOnline = false
        context.stopService(Intent(context, DeskService::class.java))
        stop()
        _signedOutTick.update { it + 1 }
    }

    private val _signedOutTick = MutableStateFlow(0)
    /** Bumps when the session ends (sign-out or expired token). */
    val signedOutTick: StateFlow<Int> = _signedOutTick.asStateFlow()

    private inner class Listener(private val closed: CompletableDeferred<Unit>, private val opened: () -> Unit) : WebSocketListener() {
        override fun onOpen(webSocket: WebSocket, response: Response) {
            opened()
            _state.update { it.copy(connection = Connection.CONNECTED, error = null) }
            if (store.wantOnline) webSocket.send(Protocol.online(true))
        }

        override fun onMessage(webSocket: WebSocket, text: String) {
            val e = Protocol.parse(text) ?: return
            _state.update { it.reduce(e, System.currentTimeMillis()) }
        }

        override fun onClosed(webSocket: WebSocket, code: Int, reason: String) {
            closed.complete(Unit)
        }

        override fun onFailure(webSocket: WebSocket, t: Throwable, response: Response?) {
            _state.update { it.copy(error = t.message ?: "Connection lost") }
            closed.complete(Unit)
        }
    }
}
