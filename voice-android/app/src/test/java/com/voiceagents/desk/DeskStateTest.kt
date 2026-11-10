package com.voiceagents.desk

import org.junit.Assert.assertEquals
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertNull
import org.junit.Test

class DeskStateTest {
    private val online = DeskState(connection = Connection.CONNECTED, online = true)
    private fun offer(id: String = "o1") = DeskEvent.Offer(id, "c1", "+919800000001", "Sales", null, null, 5)

    @Test
    fun offerCountsDownFromWhenItArrived() {
        val s = online.reduce(offer(), nowMs = 10_000)
        val o = s.offer!!
        assertEquals(5_000, o.leftMs(10_000))
        assertEquals(2_000, o.leftMs(13_000))
        assertEquals(0, o.leftMs(20_000))
        assertEquals("Sales call", o.title())
    }

    @Test
    fun closingAnotherOfferKeepsTheCurrentOne() {
        val s = online.reduce(offer("o2"), 0)
        assertNotNull(s.reduce(DeskEvent.OfferClosed("o1", "taken"), 1).offer)
        assertNull(s.reduce(DeskEvent.OfferClosed("o2", "timeout"), 1).offer)
    }

    @Test
    fun stateThatIsNotOfferedClearsTheOffer() {
        val s = online.reduce(offer(), 0)
        assertNotNull(s.reduce(DeskEvent.State(true, Busy.OFFERED, "c1", 0), 1).offer)
        assertNull(s.reduce(DeskEvent.State(true, null, null, 0), 1).offer)
    }

    @Test
    fun callTimerStartsOnConnectAndSurvivesRepeats() {
        var s = online.reduce(offer(), 0)
        s = s.reduce(DeskEvent.CallState("c1", CallPhase.RINGING_YOU, "+919800000001", null), 1_000)
        assertNull(s.offer)
        assertNull(s.call!!.sinceMs)
        s = s.reduce(DeskEvent.CallState("c1", CallPhase.CONNECTED, null, null), 5_000)
        assertEquals(5_000L, s.call!!.sinceMs)
        assertEquals("+919800000001", s.call!!.party)
        s = s.reduce(DeskEvent.CallState("c1", CallPhase.CONNECTED, null, null), 9_000)
        assertEquals(5_000L, s.call!!.sinceMs)
        assertEquals("On a call", s.statusLine())
        s = s.reduce(DeskEvent.CallState("c1", CallPhase.ENDED, null, null), 60_000)
        assertEquals(5_000L, s.call!!.sinceMs)
    }

    @Test
    fun disconnectDropsTheOffer() {
        val s = online.reduce(offer(), 0).disconnected()
        assertNull(s.offer)
        assertEquals("Connecting…", s.statusLine())
    }

    @Test
    fun statusLines() {
        assertEquals("Offline", DeskState(connection = Connection.CONNECTED).statusLine())
        assertEquals("Online · 1 call today", online.copy(callsToday = 1).statusLine())
        assertEquals("Online · 2 calls today", online.copy(callsToday = 2).statusLine())
        assertEquals("Call waiting for you", online.copy(busy = Busy.OFFERED).statusLine())
    }
}
