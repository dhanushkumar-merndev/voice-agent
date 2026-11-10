package com.voiceagents.desk

import android.app.Application
import android.app.NotificationChannel
import android.app.NotificationManager
import androidx.core.content.ContextCompat
import android.content.Intent

class App : Application() {
    lateinit var desk: Desk
        private set

    override fun onCreate() {
        super.onCreate()
        desk = Desk(this, Store(this))
        channels()
        if (desk.store.signedIn) {
            desk.start()
            if (desk.store.wantOnline) {
                runCatching { ContextCompat.startForegroundService(this, Intent(this, DeskService::class.java)) }
            }
        }
    }

    private fun channels() {
        val nm = getSystemService(NotificationManager::class.java)
        nm.createNotificationChannel(
            NotificationChannel(CHANNEL_STATUS, "Desk status", NotificationManager.IMPORTANCE_LOW).apply {
                description = "Shows that you are Online for calls"
                setShowBadge(false)
            },
        )
        nm.createNotificationChannel(
            NotificationChannel(CHANNEL_OFFERS, "Incoming calls", NotificationManager.IMPORTANCE_HIGH).apply {
                description = "A waiting call you can accept"
                enableVibration(true)
                vibrationPattern = longArrayOf(0, 600, 400, 600)
                // The service plays the ringtone itself so it stops the
                // moment the offer is taken or moves on.
                setSound(null, null)
                lockscreenVisibility = android.app.Notification.VISIBILITY_PUBLIC
            },
        )
    }

    companion object {
        const val CHANNEL_STATUS = "status"
        const val CHANNEL_OFFERS = "offers"
    }
}

val android.content.Context.desk: Desk get() = (applicationContext as App).desk
