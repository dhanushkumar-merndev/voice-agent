package com.voiceagents.desk

import android.app.Notification
import android.app.NotificationManager
import android.app.PendingIntent
import android.content.Intent
import android.content.pm.ServiceInfo
import android.media.AudioAttributes
import android.media.Ringtone
import android.media.RingtoneManager
import android.os.Build
import androidx.core.app.NotificationCompat
import androidx.core.app.ServiceCompat
import androidx.lifecycle.LifecycleService
import androidx.lifecycle.lifecycleScope
import kotlinx.coroutines.launch

/**
 * Runs while the person is Online: keeps the process (and so the desk
 * WebSocket) alive, shows an ongoing status notification, and turns each
 * offer into a ringing, full-screen call notification with Accept/Decline.
 */
class DeskService : LifecycleService() {
    private var ringtone: Ringtone? = null
    private var shownOffer: String? = null

    override fun onCreate() {
        super.onCreate()
        val type = if (Build.VERSION.SDK_INT >= 34) ServiceInfo.FOREGROUND_SERVICE_TYPE_SPECIAL_USE else 0
        ServiceCompat.startForeground(this, STATUS_ID, status(desk.state.value), type)
        desk.start()
        lifecycleScope.launch {
            desk.state.collect { s ->
                nm().notify(STATUS_ID, status(s))
                val offer = s.offer
                if (offer != null && offer.offerId != shownOffer) {
                    shownOffer = offer.offerId
                    nm().notify(OFFER_ID, offerNotification(offer))
                    ring(true)
                } else if (offer == null && shownOffer != null) {
                    shownOffer = null
                    nm().cancel(OFFER_ID)
                    ring(false)
                }
            }
        }
    }

    override fun onStartCommand(intent: Intent?, flags: Int, startId: Int): Int {
        super.onStartCommand(intent, flags, startId)
        when (intent?.action) {
            ACTION_ACCEPT -> desk.accept()
            ACTION_DECLINE -> desk.decline()
            ACTION_OFFLINE -> desk.setOnline(false)
        }
        return START_STICKY
    }

    override fun onDestroy() {
        ring(false)
        nm().cancel(OFFER_ID)
        super.onDestroy()
    }

    private fun nm() = getSystemService(NotificationManager::class.java)

    private fun ring(on: Boolean) {
        if (!on) {
            ringtone?.stop()
            ringtone = null
            return
        }
        if (ringtone?.isPlaying == true) return
        ringtone = RingtoneManager.getRingtone(this, RingtoneManager.getDefaultUri(RingtoneManager.TYPE_RINGTONE))?.apply {
            audioAttributes = AudioAttributes.Builder().setUsage(AudioAttributes.USAGE_NOTIFICATION_RINGTONE).build()
            if (Build.VERSION.SDK_INT >= 28) isLooping = true
            play()
        }
    }

    private fun pending(action: String, code: Int): PendingIntent =
        PendingIntent.getService(this, code, Intent(this, DeskService::class.java).setAction(action), PendingIntent.FLAG_IMMUTABLE or PendingIntent.FLAG_UPDATE_CURRENT)

    private fun openApp(): PendingIntent =
        PendingIntent.getActivity(this, 0, Intent(this, MainActivity::class.java).addFlags(Intent.FLAG_ACTIVITY_SINGLE_TOP), PendingIntent.FLAG_IMMUTABLE)

    private fun status(s: DeskState): Notification =
        NotificationCompat.Builder(this, App.CHANNEL_STATUS)
            .setSmallIcon(R.drawable.ic_notify)
            .setContentTitle(getString(R.string.app_name))
            .setContentText(s.statusLine())
            .setOngoing(true)
            .setOnlyAlertOnce(true)
            .setContentIntent(openApp())
            .addAction(0, "Go offline", pending(ACTION_OFFLINE, 3))
            .build()

    private fun offerNotification(o: ActiveOffer): Notification {
        val full = PendingIntent.getActivity(
            this,
            1,
            Intent(this, IncomingActivity::class.java).addFlags(Intent.FLAG_ACTIVITY_NEW_TASK),
            PendingIntent.FLAG_IMMUTABLE or PendingIntent.FLAG_UPDATE_CURRENT,
        )
        return NotificationCompat.Builder(this, App.CHANNEL_OFFERS)
            .setSmallIcon(R.drawable.ic_notify)
            .setContentTitle(o.title())
            .setContentText(listOfNotNull(o.caller, o.team).joinToString(" · "))
            .setCategory(NotificationCompat.CATEGORY_CALL)
            .setPriority(NotificationCompat.PRIORITY_MAX)
            .setVisibility(NotificationCompat.VISIBILITY_PUBLIC)
            .setFullScreenIntent(full, true)
            .setContentIntent(full)
            .setTimeoutAfter(o.secs * 1000L + 1000L)
            .setAutoCancel(true)
            .addAction(0, "Decline", pending(ACTION_DECLINE, 2))
            .addAction(0, "Accept", pending(ACTION_ACCEPT, 1))
            .build()
    }

    companion object {
        const val ACTION_ACCEPT = "com.voiceagents.desk.ACCEPT"
        const val ACTION_DECLINE = "com.voiceagents.desk.DECLINE"
        const val ACTION_OFFLINE = "com.voiceagents.desk.OFFLINE"
        private const val STATUS_ID = 1
        private const val OFFER_ID = 2
    }
}
