package com.voiceagents.desk

import kotlin.math.max

enum class Connection { DISCONNECTED, CONNECTING, CONNECTED }

/** A waiting call on screen. */
data class ActiveOffer(
    val offerId: String,
    val callId: String,
    val caller: String,
    val label: String?,
    val team: String?,
    val secs: Int,
    val receivedAtMs: Long,
) {
    fun leftMs(nowMs: Long): Long = max(0, receivedAtMs + secs * 1000L - nowMs)
    fun title(): String = label?.let { "$it call" } ?: "Incoming call"
}

/** The person's own call (accepted or placed). */
data class ActiveCall(
    val callId: String,
    val phase: CallPhase,
    val party: String?,
    /** Phone clock when it connected. */
    val sinceMs: Long?,
    val reason: String?,
)

/** Everything the screens and the notification show. */
data class DeskState(
    val connection: Connection = Connection.DISCONNECTED,
    val name: String? = null,
    val online: Boolean = false,
    val busy: Busy? = null,
    val callsToday: Int = 0,
    val offer: ActiveOffer? = null,
    val call: ActiveCall? = null,
    val error: String? = null,
) {
    /** One reducer for every server message; `nowMs` is the phone clock. */
    fun reduce(e: DeskEvent, nowMs: Long): DeskState = when (e) {
        is DeskEvent.Hello -> copy(name = e.name, error = null)
        is DeskEvent.State -> copy(
            online = e.online,
            busy = e.busy,
            callsToday = e.callsToday,
            offer = if (e.busy == Busy.OFFERED) offer else null,
        )
        is DeskEvent.Offer -> copy(
            offer = ActiveOffer(e.offerId, e.callId, e.caller, e.label, e.team, e.secs, nowMs),
        )
        is DeskEvent.OfferClosed -> if (offer?.offerId == e.offerId) copy(offer = null) else this
        is DeskEvent.CallState -> {
            val prev = call?.takeIf { it.callId == e.callId }
            val since = when {
                e.phase == CallPhase.CONNECTED -> prev?.sinceMs ?: nowMs
                else -> prev?.sinceMs
            }
            copy(
                offer = null,
                call = ActiveCall(e.callId, e.phase, e.party ?: prev?.party, since, e.reason),
            )
        }
        is DeskEvent.Error -> copy(error = e.message)
        DeskEvent.Pong -> this
    }

    /** The socket closed: offers can no longer be answered. */
    fun disconnected(): DeskState = copy(connection = Connection.DISCONNECTED, offer = null)

    /** Short line for the ongoing notification and the header. */
    fun statusLine(): String = when {
        connection != Connection.CONNECTED -> "Connecting…"
        call?.phase == CallPhase.CONNECTED -> "On a call"
        busy == Busy.RINGING || call?.phase == CallPhase.RINGING_YOU -> "Your phone is ringing — pick up"
        busy == Busy.OFFERED -> "Call waiting for you"
        online -> "Online · $callsToday call${if (callsToday == 1) "" else "s"} today"
        else -> "Offline"
    }
}
