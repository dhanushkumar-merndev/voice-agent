package com.voiceagents.desk.ui

import android.media.AudioAttributes
import android.media.MediaPlayer
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.widthIn
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.Button
import androidx.compose.material3.Card
import androidx.compose.material3.CardDefaults
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Scaffold
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.material3.TopAppBar
import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.unit.dp
import com.voiceagents.desk.CallDetail
import com.voiceagents.desk.Desk
import com.voiceagents.desk.Turn
import kotlinx.coroutines.delay
import kotlinx.coroutines.launch

/** One call: facts, summary, recording and the transcript. */
@OptIn(ExperimentalMaterial3Api::class)
@Composable
fun CallScreen(desk: Desk, callId: String, onBack: () -> Unit) {
    var call by remember { mutableStateOf<CallDetail?>(null) }
    var error by remember { mutableStateOf<String?>(null) }

    // Summary and transcript arrive a little after the call ends, so poll a while.
    LaunchedEffect(callId) {
        repeat(20) {
            runCatching { desk.api().call(callId) }
                .onSuccess { call = it; error = null }
                .onFailure { error = it.message ?: "Could not load the call" }
            val c = call
            if (c != null && !c.inProgress && c.row.summary != null && c.transcript.isNotEmpty()) return@LaunchedEffect
            delay(4000)
        }
    }

    Scaffold(
        topBar = {
            TopAppBar(
                title = { Text(call?.row?.let { it.name.ifBlank { it.number } } ?: "Call") },
                navigationIcon = { TextButton(onClick = onBack) { Text("Back") } },
            )
        },
    ) { pad ->
        val c = call
        if (c == null) {
            Column(Modifier.fillMaxSize().padding(pad).padding(16.dp)) {
                Text(error ?: "Loading…", color = if (error != null) MaterialTheme.colorScheme.error else MaterialTheme.colorScheme.onSurfaceVariant)
            }
            return@Scaffold
        }
        LazyColumn(
            Modifier.fillMaxSize().padding(pad),
            contentPadding = PaddingValues(16.dp),
            verticalArrangement = Arrangement.spacedBy(12.dp),
        ) {
            item { Facts(c) }
            c.row.summary?.let { s ->
                item {
                    Card(Modifier.fillMaxWidth()) {
                        Column(Modifier.padding(16.dp), verticalArrangement = Arrangement.spacedBy(6.dp)) {
                            Text("Summary", style = MaterialTheme.typography.titleSmall)
                            Text(s, style = MaterialTheme.typography.bodyMedium)
                        }
                    }
                }
            }
            if (c.recordingUrl != null) item { Recording(desk, callId) }
            item { Text("Transcript", style = MaterialTheme.typography.titleMedium, modifier = Modifier.padding(top = 4.dp)) }
            if (c.transcript.isEmpty()) {
                item {
                    Text(
                        if (c.inProgress) "The transcript appears after the call ends." else "No transcript yet.",
                        color = MaterialTheme.colorScheme.onSurfaceVariant,
                    )
                }
            } else {
                items(c.transcript) { t -> Bubble(t, c.staffName) }
            }
        }
    }
}

@Composable
private fun Facts(c: CallDetail) {
    val r = c.row
    val handled = when (r.handledBy) {
        "staff" -> c.staffName?.let { "Talked with $it" } ?: "Staff"
        "ai" -> r.who?.let { "AI agent · $it" } ?: "AI agent"
        else -> null
    }
    Card(Modifier.fillMaxWidth(), colors = CardDefaults.cardColors(containerColor = MaterialTheme.colorScheme.surfaceVariant)) {
        Column(Modifier.padding(16.dp), verticalArrangement = Arrangement.spacedBy(4.dp)) {
            Text(r.number, style = MaterialTheme.typography.titleMedium)
            Text(
                listOfNotNull(
                    if (r.direction == "inbound") "Incoming" else "Outgoing",
                    r.status.replace('_', ' '),
                    r.durationSecs?.let { clock(it.toLong()) },
                ).joinToString(" · "),
                style = MaterialTheme.typography.bodyMedium,
            )
            handled?.let { Text(it, style = MaterialTheme.typography.bodySmall) }
            c.businessNumber?.let { Text("Business number $it", style = MaterialTheme.typography.bodySmall, color = MaterialTheme.colorScheme.onSurfaceVariant) }
            Text(localTime(r.createdAt), style = MaterialTheme.typography.bodySmall, color = MaterialTheme.colorScheme.onSurfaceVariant)
        }
    }
}

/**
 * Plays the recording. The backend hands out signed storage links that last
 * a few minutes, so a fresh one is fetched on Play. The link carries its own
 * signature: no session token is sent with it.
 */
@Composable
private fun Recording(desk: Desk, callId: String) {
    val scope = rememberCoroutineScope()
    var player by remember { mutableStateOf<MediaPlayer?>(null) }
    var playing by remember { mutableStateOf(false) }
    var loading by remember { mutableStateOf(false) }
    var error by remember { mutableStateOf<String?>(null) }
    DisposableEffect(callId) { onDispose { player?.release(); player = null } }

    fun failed(msg: String) {
        error = msg
        playing = false
        loading = false
        player?.release()
        player = null
    }

    fun toggle() {
        player?.let { p ->
            if (p.isPlaying) p.pause() else p.start()
            playing = p.isPlaying
            return
        }
        error = null
        loading = true
        scope.launch {
            val url = runCatching { desk.api().call(callId).recordingUrl }.getOrNull()
            if (url == null) return@launch failed("The recording is not ready yet")
            try {
                player = MediaPlayer().apply {
                    setAudioAttributes(AudioAttributes.Builder().setUsage(AudioAttributes.USAGE_MEDIA).setContentType(AudioAttributes.CONTENT_TYPE_SPEECH).build())
                    setOnPreparedListener { it.start(); playing = true; loading = false }
                    setOnCompletionListener { playing = false }
                    setOnErrorListener { _, _, _ -> failed("Could not play the recording"); true }
                    setDataSource(url)
                    prepareAsync()
                }
            } catch (e: Exception) {
                failed(e.message ?: "Could not play the recording")
            }
        }
    }

    Card {
        Row(Modifier.fillMaxWidth().padding(16.dp), verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.SpaceBetween) {
            Column(Modifier.weight(1f)) {
                Text("Recording", style = MaterialTheme.typography.titleSmall)
                error?.let { Text(it, style = MaterialTheme.typography.bodySmall, color = MaterialTheme.colorScheme.error) }
            }
            Button(onClick = ::toggle, enabled = !loading) { Text(if (loading) "Loading…" else if (playing) "Pause" else "Play") }
        }
    }
}

@Composable
private fun Bubble(t: Turn, staffName: String?) {
    val mine = t.role == "staff" || t.role == "assistant"
    val who = when (t.role) {
        "staff" -> staffName ?: "Staff"
        "assistant" -> "Agent"
        "user" -> "Caller"
        else -> t.role
    }
    Column(Modifier.fillMaxWidth(), horizontalAlignment = if (mine) Alignment.End else Alignment.Start) {
        Text(who, style = MaterialTheme.typography.labelSmall, color = MaterialTheme.colorScheme.onSurfaceVariant)
        Surface(
            shape = RoundedCornerShape(12.dp),
            color = if (mine) MaterialTheme.colorScheme.primaryContainer else MaterialTheme.colorScheme.surfaceVariant,
            modifier = Modifier.widthIn(max = 320.dp),
        ) {
            Text(t.text, Modifier.padding(horizontal = 12.dp, vertical = 8.dp), style = MaterialTheme.typography.bodyMedium)
        }
    }
}
