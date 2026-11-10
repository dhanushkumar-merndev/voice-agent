package com.voiceagents.desk

import org.json.JSONException
import org.json.JSONObject

/** What the person is doing, as the server sees it. */
enum class Busy(val wire: String) {
    OFFERED("offered"),
    RINGING("ringing"),
    ON_CALL("on_call");

    companion object {
        fun of(s: String?): Busy? = entries.firstOrNull { it.wire == s }
    }
}

/** Stage of the person's own call. */
enum class CallPhase(val wire: String) {
    RINGING_YOU("ringing_you"),
    DIALING_CUSTOMER("dialing_customer"),
    CONNECTED("connected"),
    MISSED("missed"),
    ENDED("ended");

    val live: Boolean get() = this == RINGING_YOU || this == DIALING_CUSTOMER || this == CONNECTED

    companion object {
        fun of(s: String?): CallPhase? = entries.firstOrNull { it.wire == s }
    }
}

/** A message from the server on the desk WebSocket. */
sealed interface DeskEvent {
    data class Hello(val userId: String, val name: String) : DeskEvent
    data class State(val online: Boolean, val busy: Busy?, val callId: String?, val callsToday: Int) : DeskEvent
    data class Offer(
        val offerId: String,
        val callId: String,
        val caller: String,
        val label: String?,
        val team: String?,
        val businessNumber: String?,
        /** Seconds to accept; counted from when the phone received it, so clock skew does not matter. */
        val secs: Int,
    ) : DeskEvent
    data class OfferClosed(val offerId: String, val reason: String?) : DeskEvent
    data class CallState(val callId: String, val phase: CallPhase, val party: String?, val reason: String?) : DeskEvent
    data object Pong : DeskEvent
    data class Error(val message: String) : DeskEvent
}

/** JSON in and out of the desk WebSocket (same protocol as the web dashboard). */
object Protocol {
    fun parse(text: String): DeskEvent? = try {
        val o = JSONObject(text)
        when (o.optString("type")) {
            "hello" -> DeskEvent.Hello(o.optString("user_id"), o.optString("name"))
            "state" -> DeskEvent.State(
                online = o.optBoolean("online"),
                busy = Busy.of(o.str("busy")),
                callId = o.str("call_id"),
                callsToday = o.optInt("calls_today"),
            )
            "offer" -> {
                val id = o.str("offer_id")
                val call = o.str("call_id")
                if (id == null || call == null) {
                    null
                } else {
                    DeskEvent.Offer(
                        offerId = id,
                        callId = call,
                        caller = o.str("caller") ?: "Unknown caller",
                        label = o.str("label"),
                        team = o.str("team"),
                        businessNumber = o.str("business_number"),
                        secs = o.optInt("secs", 5).coerceIn(1, 120),
                    )
                }
            }
            "offer_closed" -> o.str("offer_id")?.let { DeskEvent.OfferClosed(it, o.str("reason")) }
            "call_state" -> {
                val call = o.str("call_id")
                val phase = CallPhase.of(o.str("state"))
                if (call == null || phase == null) null
                else DeskEvent.CallState(call, phase, o.str("caller") ?: o.str("to"), o.str("reason"))
            }
            "pong" -> DeskEvent.Pong
            "error" -> DeskEvent.Error(o.optString("message", "error"))
            else -> null
        }
    } catch (_: JSONException) {
        null
    }

    fun online(on: Boolean): String = JSONObject().put("type", "online").put("online", on).toString()
    fun accept(offerId: String): String = JSONObject().put("type", "accept").put("offer_id", offerId).toString()
    fun decline(offerId: String): String = JSONObject().put("type", "decline").put("offer_id", offerId).toString()
    fun ping(): String = JSONObject().put("type", "ping").toString()

    /** Desk socket address on the server the app signed in to (the ticket's URL may name another host). */
    fun socketUrl(server: String, ticketUrl: String): String {
        val path = ticketUrl.substringAfter("://").let { rest -> rest.indexOf('/').let { if (it < 0) "" else rest.substring(it) } }
        val base = server.trimEnd('/')
        val ws = when {
            base.startsWith("https://") -> "wss://" + base.removePrefix("https://")
            base.startsWith("http://") -> "ws://" + base.removePrefix("http://")
            else -> base
        }
        return ws + path
    }

    private fun JSONObject.str(key: String): String? =
        if (!has(key) || isNull(key)) null else optString(key).takeIf { it.isNotEmpty() }
}
