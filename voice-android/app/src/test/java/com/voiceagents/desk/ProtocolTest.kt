package com.voiceagents.desk

import org.json.JSONObject
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

class ProtocolTest {
    @Test
    fun parsesOffer() {
        val e = Protocol.parse("""{"type":"offer","offer_id":"o1","call_id":"c1","caller":"+919800000001","label":"Sales","team":"Front desk","secs":5}""")
        assertEquals(DeskEvent.Offer("o1", "c1", "+919800000001", "Sales", "Front desk", null, 5), e)
    }

    @Test
    fun offerWithoutIdsIsIgnored() {
        assertNull(Protocol.parse("""{"type":"offer","call_id":"c1"}"""))
        assertNull(Protocol.parse("""{"type":"offer","offer_id":"o1"}"""))
    }

    @Test
    fun offerSecondsAreClamped() {
        val e = Protocol.parse("""{"type":"offer","offer_id":"o","call_id":"c","secs":0}""") as DeskEvent.Offer
        assertEquals(1, e.secs)
        assertEquals("Unknown caller", e.caller)
    }

    @Test
    fun parsesStateAndCallState() {
        assertEquals(
            DeskEvent.State(online = true, busy = Busy.ON_CALL, callId = "c1", callsToday = 3),
            Protocol.parse("""{"type":"state","online":true,"busy":"on_call","call_id":"c1","calls_today":3}"""),
        )
        assertEquals(
            DeskEvent.State(online = false, busy = null, callId = null, callsToday = 0),
            Protocol.parse("""{"type":"state","online":false,"busy":null,"call_id":null,"calls_today":0}"""),
        )
        assertEquals(
            DeskEvent.CallState("c1", CallPhase.CONNECTED, "+919800000001", null),
            Protocol.parse("""{"type":"call_state","call_id":"c1","state":"connected","to":"+919800000001"}"""),
        )
        assertNull(Protocol.parse("""{"type":"call_state","call_id":"c1","state":"weird"}"""))
    }

    @Test
    fun junkIsIgnored() {
        assertNull(Protocol.parse("not json"))
        assertNull(Protocol.parse("""{"type":"something_new"}"""))
        assertEquals(DeskEvent.Pong, Protocol.parse("""{"type":"pong"}"""))
    }

    @Test
    fun outgoingMessages() {
        val a = JSONObject(Protocol.accept("o1"))
        assertEquals("accept", a.getString("type"))
        assertEquals("o1", a.getString("offer_id"))
        assertTrue(JSONObject(Protocol.online(true)).getBoolean("online"))
        assertEquals("decline", JSONObject(Protocol.decline("o1")).getString("type"))
    }

    @Test
    fun socketUrlUsesTheSignedInServer() {
        assertEquals(
            "wss://voice.example.com/v1/desk/ws?ticket=abc",
            Protocol.socketUrl("https://voice.example.com/", "ws://127.0.0.1:8080/v1/desk/ws?ticket=abc"),
        )
        assertEquals(
            "ws://10.0.2.2:8080/v1/desk/ws?ticket=t",
            Protocol.socketUrl("http://10.0.2.2:8080", "wss://other.host/v1/desk/ws?ticket=t"),
        )
    }
}
