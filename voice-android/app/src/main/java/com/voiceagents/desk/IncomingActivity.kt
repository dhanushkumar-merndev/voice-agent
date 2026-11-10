package com.voiceagents.desk

import android.os.Bundle
import androidx.activity.ComponentActivity
import androidx.activity.compose.setContent
import androidx.activity.enableEdgeToEdge
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.safeDrawingPadding
import androidx.compose.material3.Button
import androidx.compose.material3.ButtonDefaults
import androidx.compose.material3.LinearProgressIndicator
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableLongStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.dp
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import com.voiceagents.desk.ui.Accept
import com.voiceagents.desk.ui.DeskTheme
import kotlinx.coroutines.delay

/**
 * Full-screen card for a waiting call, shown over the lock screen by the
 * offer notification. Closes itself when the offer is taken, declined or
 * moves on to someone else.
 */
class IncomingActivity : ComponentActivity() {
    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        enableEdgeToEdge()
        val desk = desk
        setContent {
            DeskTheme {
                Surface(Modifier.fillMaxSize()) {
                    val s by desk.state.collectAsStateWithLifecycle()
                    val offer = s.offer
                    LaunchedEffect(offer == null) { if (offer == null) finish() }
                    if (offer == null) return@Surface

                    var now by remember { mutableLongStateOf(System.currentTimeMillis()) }
                    LaunchedEffect(offer.offerId) {
                        while (true) {
                            now = System.currentTimeMillis()
                            delay(100)
                        }
                    }
                    val left = offer.leftMs(now)
                    Column(
                        Modifier.fillMaxSize().safeDrawingPadding().padding(24.dp),
                        verticalArrangement = Arrangement.SpaceBetween,
                        horizontalAlignment = Alignment.CenterHorizontally,
                    ) {
                        Column(horizontalAlignment = Alignment.CenterHorizontally, verticalArrangement = Arrangement.spacedBy(8.dp)) {
                            Spacer(Modifier.height(48.dp))
                            Text(offer.title(), style = MaterialTheme.typography.titleMedium, color = MaterialTheme.colorScheme.onSurfaceVariant)
                            Text(offer.caller, style = MaterialTheme.typography.headlineLarge, fontWeight = FontWeight.SemiBold)
                            offer.team?.let { Text(it, style = MaterialTheme.typography.bodyLarge) }
                        }
                        Column(Modifier.fillMaxWidth(), verticalArrangement = Arrangement.spacedBy(16.dp)) {
                            Text("${(left + 999) / 1000} s to accept", Modifier.align(Alignment.CenterHorizontally))
                            LinearProgressIndicator(progress = { left / (offer.secs * 1000f) }, modifier = Modifier.fillMaxWidth())
                            Text(
                                "After you accept, your business number calls this phone. Answer it to talk.",
                                style = MaterialTheme.typography.bodySmall,
                                color = MaterialTheme.colorScheme.onSurfaceVariant,
                            )
                            Row(horizontalArrangement = Arrangement.spacedBy(16.dp)) {
                                Button(
                                    onClick = { desk.decline(); finish() },
                                    colors = ButtonDefaults.buttonColors(containerColor = MaterialTheme.colorScheme.error),
                                    modifier = Modifier.weight(1f).height(64.dp),
                                ) { Text("Decline") }
                                Button(
                                    onClick = { desk.accept(); finish() },
                                    colors = ButtonDefaults.buttonColors(containerColor = Accept),
                                    modifier = Modifier.weight(1f).height(64.dp),
                                ) { Text("Accept") }
                            }
                        }
                    }
                }
            }
        }
    }
}
