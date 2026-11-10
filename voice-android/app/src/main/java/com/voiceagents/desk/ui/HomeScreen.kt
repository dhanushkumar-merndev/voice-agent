package com.voiceagents.desk.ui

import android.annotation.SuppressLint
import android.content.Intent
import android.net.Uri
import android.os.PowerManager
import android.provider.Settings
import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.material3.AlertDialog
import androidx.compose.material3.Button
import androidx.compose.material3.ButtonDefaults
import androidx.compose.material3.Card
import androidx.compose.material3.CardDefaults
import androidx.compose.material3.DropdownMenu
import androidx.compose.material3.DropdownMenuItem
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.ExtendedFloatingActionButton
import androidx.compose.material3.HorizontalDivider
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.OutlinedButton
import androidx.compose.material3.OutlinedTextField
import androidx.compose.material3.Scaffold
import androidx.compose.material3.SnackbarHost
import androidx.compose.material3.SnackbarHostState
import androidx.compose.material3.Switch
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.material3.TopAppBar
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableLongStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.input.KeyboardType
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import com.voiceagents.desk.Busy
import com.voiceagents.desk.CallPhase
import com.voiceagents.desk.CallRow
import com.voiceagents.desk.Connection
import com.voiceagents.desk.Desk
import kotlinx.coroutines.delay
import kotlinx.coroutines.launch

@OptIn(ExperimentalMaterial3Api::class)
@Composable
fun HomeScreen(desk: Desk, onOpenCall: (String) -> Unit) {
    val s by desk.state.collectAsStateWithLifecycle()
    val hasPhone by desk.hasPhone.collectAsStateWithLifecycle()
    val scope = rememberCoroutineScope()
    val snack = remember { SnackbarHostState() }
    var calls by remember { mutableStateOf<List<CallRow>?>(null) }
    var menu by remember { mutableStateOf(false) }
    var dialing by remember { mutableStateOf(false) }

    suspend fun reload() {
        calls = runCatching { desk.api().calls() }.getOrElse {
            snack.showSnackbar(it.message ?: "Could not load calls")
            calls
        }
    }
    LaunchedEffect(Unit) { reload() }
    // Refresh the list after each call of your own ends.
    LaunchedEffect(s.call?.phase) { if (s.call?.phase == CallPhase.ENDED) { delay(1500); reload() } }

    Scaffold(
        topBar = {
            TopAppBar(
                title = { Text(s.name ?: "Voice Desk") },
                actions = {
                    TextButton(onClick = { menu = true }) { Text("Menu") }
                    DropdownMenu(expanded = menu, onDismissRequest = { menu = false }) {
                        DropdownMenuItem(text = { Text("Refresh calls") }, onClick = { menu = false; scope.launch { reload() } })
                        DropdownMenuItem(text = { Text("Sign out") }, onClick = { menu = false; scope.launch { desk.signOut() } })
                    }
                },
            )
        },
        floatingActionButton = {
            if (hasPhone && s.call?.phase?.live != true) {
                ExtendedFloatingActionButton(onClick = { dialing = true }) { Text("Call a customer") }
            }
        },
        snackbarHost = { SnackbarHost(snack) },
    ) { pad ->
        LazyColumn(
            Modifier.fillMaxSize().padding(pad),
            contentPadding = PaddingValues(16.dp, 8.dp, 16.dp, 96.dp),
            verticalArrangement = Arrangement.spacedBy(12.dp),
        ) {
            item { OnlineCard(desk, hasPhone) }
            s.call?.let { c -> item { CallCard(desk, c.callId, c.phase, c.party, c.sinceMs, c.reason, onOpenCall) } }
            item { BatteryHint() }
            item {
                Text("Recent calls", style = MaterialTheme.typography.titleMedium, modifier = Modifier.padding(top = 8.dp))
            }
            when {
                calls == null -> item { Text("Loading…", color = MaterialTheme.colorScheme.onSurfaceVariant) }
                calls!!.isEmpty() -> item { Text("No calls yet.", color = MaterialTheme.colorScheme.onSurfaceVariant) }
                else -> items(calls!!, key = { it.id }) { c ->
                    CallRowItem(c) { onOpenCall(c.id) }
                    HorizontalDivider()
                }
            }
        }
    }

    if (dialing) DialDialog(desk, onDone = { msg -> dialing = false; msg?.let { scope.launch { snack.showSnackbar(it) } } })
}

@Composable
private fun OnlineCard(desk: Desk, hasPhone: Boolean) {
    val s by desk.state.collectAsStateWithLifecycle()
    val connected = s.connection == Connection.CONNECTED
    val dot = when {
        s.busy != null -> Color(0xFFF59E0B)
        s.online && connected -> Accept
        else -> MaterialTheme.colorScheme.outline
    }
    Card {
        Column(Modifier.padding(16.dp), verticalArrangement = Arrangement.spacedBy(8.dp)) {
            Row(verticalAlignment = Alignment.CenterVertically) {
                Box(Modifier.size(12.dp).background(dot, CircleShape))
                Spacer(Modifier.width(12.dp))
                Column(Modifier.weight(1f)) {
                    Text(if (s.online) "Online" else "Offline", style = MaterialTheme.typography.titleLarge, fontWeight = FontWeight.SemiBold)
                    if (s.online || !connected) Text(s.statusLine(), style = MaterialTheme.typography.bodyMedium, color = MaterialTheme.colorScheme.onSurfaceVariant)
                }
                Switch(checked = s.online, enabled = connected && hasPhone && s.busy != Busy.ON_CALL, onCheckedChange = desk::setOnline)
            }
            Text(
                when {
                    !hasPhone -> "Ask your admin to add your mobile number under Team first."
                    s.online -> "Waiting calls ring here. Tap Accept, then answer when your business number calls you."
                    else -> "Turn on to take incoming calls."
                },
                style = MaterialTheme.typography.bodySmall,
                color = MaterialTheme.colorScheme.onSurfaceVariant,
            )
            if (!connected && s.error != null) {
                Text(s.error!!, style = MaterialTheme.typography.bodySmall, color = MaterialTheme.colorScheme.error)
            }
        }
    }
}

private val PHASE_TEXT = mapOf(
    CallPhase.RINGING_YOU to "Your phone is ringing — pick up",
    CallPhase.DIALING_CUSTOMER to "Calling the customer…",
    CallPhase.CONNECTED to "Connected",
    CallPhase.MISSED to "You did not pick up; the call moved on",
    CallPhase.ENDED to "Call ended",
)

@Composable
private fun CallCard(desk: Desk, callId: String, phase: CallPhase, party: String?, sinceMs: Long?, reason: String?, onOpen: (String) -> Unit) {
    val scope = rememberCoroutineScope()
    var now by remember { mutableLongStateOf(System.currentTimeMillis()) }
    LaunchedEffect(sinceMs) {
        while (sinceMs != null) {
            now = System.currentTimeMillis()
            delay(1000)
        }
    }
    LaunchedEffect(phase) {
        if (!phase.live) {
            delay(5000)
            desk.clearCall()
        }
    }
    Card(Modifier.fillMaxWidth(), colors = CardDefaults.cardColors(containerColor = if (phase == CallPhase.CONNECTED) Accept.copy(alpha = 0.15f) else MaterialTheme.colorScheme.surfaceVariant)) {
        Column(Modifier.padding(16.dp), verticalArrangement = Arrangement.spacedBy(8.dp)) {
            Text(PHASE_TEXT[phase] ?: phase.wire, style = MaterialTheme.typography.titleMedium)
            Row {
                party?.let { Text(it, color = MaterialTheme.colorScheme.onSurfaceVariant) }
                if (phase == CallPhase.CONNECTED && sinceMs != null) {
                    Spacer(Modifier.width(8.dp))
                    Text(clock((now - sinceMs).coerceAtLeast(0) / 1000))
                }
            }
            if (phase == CallPhase.MISSED && reason != null) Text(reason, style = MaterialTheme.typography.bodySmall)
            Row(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                OutlinedButton(onClick = { onOpen(callId) }) { Text("Details") }
                if (phase.live) {
                    Button(
                        onClick = { scope.launch { runCatching { desk.api().hangup(callId) } } },
                        colors = ButtonDefaults.buttonColors(containerColor = MaterialTheme.colorScheme.error),
                    ) { Text("Hang up") }
                }
            }
        }
    }
}

/** Android may stop the connection in deep sleep unless the app is exempt. */
@SuppressLint("BatteryLife")
@Composable
private fun BatteryHint() {
    val ctx = LocalContext.current
    val pm = ctx.getSystemService(PowerManager::class.java)
    var exempt by remember { mutableStateOf(pm.isIgnoringBatteryOptimizations(ctx.packageName)) }
    if (exempt) return
    Card(colors = CardDefaults.cardColors(containerColor = MaterialTheme.colorScheme.secondaryContainer)) {
        Column(Modifier.padding(16.dp), verticalArrangement = Arrangement.spacedBy(8.dp)) {
            Text("Keep calls coming when the screen is off", style = MaterialTheme.typography.titleSmall)
            Text("Allow Voice Desk to run in the background so waiting calls still reach you.", style = MaterialTheme.typography.bodySmall)
            TextButton(onClick = {
                ctx.startActivity(Intent(Settings.ACTION_REQUEST_IGNORE_BATTERY_OPTIMIZATIONS, Uri.parse("package:${ctx.packageName}")))
                exempt = true
            }) { Text("Allow") }
        }
    }
}

@Composable
private fun CallRowItem(c: CallRow, onClick: () -> Unit) {
    Row(Modifier.fillMaxWidth().clickable(onClick = onClick).padding(vertical = 12.dp), verticalAlignment = Alignment.CenterVertically) {
        Text(if (c.direction == "inbound") "↙" else "↗", style = MaterialTheme.typography.titleMedium, modifier = Modifier.width(28.dp))
        Column(Modifier.weight(1f)) {
            Text(c.name.ifBlank { c.number }, style = MaterialTheme.typography.bodyLarge, maxLines = 1, overflow = TextOverflow.Ellipsis)
            Text(
                listOfNotNull(c.number.takeIf { c.name.isNotBlank() }, c.who, c.status.replace('_', ' ')).joinToString(" · "),
                style = MaterialTheme.typography.bodySmall,
                color = MaterialTheme.colorScheme.onSurfaceVariant,
                maxLines = 1,
                overflow = TextOverflow.Ellipsis,
            )
            c.summary?.let { Text(it, style = MaterialTheme.typography.bodySmall, maxLines = 2, overflow = TextOverflow.Ellipsis) }
        }
        c.durationSecs?.let { Text(clock(it.toLong()), style = MaterialTheme.typography.bodySmall) }
    }
}

@Composable
private fun DialDialog(desk: Desk, onDone: (String?) -> Unit) {
    var to by remember { mutableStateOf("+91") }
    var name by remember { mutableStateOf("") }
    var busy by remember { mutableStateOf(false) }
    var error by remember { mutableStateOf<String?>(null) }
    val scope = rememberCoroutineScope()
    val valid = Regex("""\+[1-9][0-9]{7,14}""").matches(to.replace(" ", ""))
    AlertDialog(
        onDismissRequest = { if (!busy) onDone(null) },
        title = { Text("Call a customer") },
        text = {
            Column(verticalArrangement = Arrangement.spacedBy(12.dp)) {
                Text("We ring your phone first, then the customer. They see your business number.", style = MaterialTheme.typography.bodySmall)
                OutlinedTextField(to, { to = it }, label = { Text("Number") }, singleLine = true, keyboardOptions = KeyboardOptions(keyboardType = KeyboardType.Phone))
                OutlinedTextField(name, { name = it }, label = { Text("Name (optional)") }, singleLine = true)
                error?.let { Text(it, color = MaterialTheme.colorScheme.error) }
            }
        },
        confirmButton = {
            Button(enabled = valid && !busy, onClick = {
                busy = true
                scope.launch {
                    try {
                        desk.api().dial(to.replace(" ", ""), name.trim())
                        onDone("Ringing your phone — pick up")
                    } catch (e: Exception) {
                        error = e.message
                        busy = false
                    }
                }
            }) { Text(if (busy) "Calling…" else "Call") }
        },
        dismissButton = { TextButton(onClick = { onDone(null) }, enabled = !busy) { Text("Cancel") } },
    )
}
