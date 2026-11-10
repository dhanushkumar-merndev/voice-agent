package com.voiceagents.desk.ui

import android.os.Build
import androidx.compose.foundation.isSystemInDarkTheme
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.darkColorScheme
import androidx.compose.material3.dynamicDarkColorScheme
import androidx.compose.material3.dynamicLightColorScheme
import androidx.compose.material3.lightColorScheme
import androidx.compose.runtime.Composable
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.platform.LocalContext

val Accept = Color(0xFF059669)
val Teal = Color(0xFF0F766E)

@Composable
fun DeskTheme(content: @Composable () -> Unit) {
    val dark = isSystemInDarkTheme()
    val ctx = LocalContext.current
    val colors = when {
        Build.VERSION.SDK_INT >= 31 -> if (dark) dynamicDarkColorScheme(ctx) else dynamicLightColorScheme(ctx)
        dark -> darkColorScheme(primary = Color(0xFF5EEAD4))
        else -> lightColorScheme(primary = Teal)
    }
    MaterialTheme(colorScheme = colors, content = content)
}

/** "1:05" from seconds. */
fun clock(secs: Long): String = "${secs / 60}:${(secs % 60).toString().padStart(2, '0')}"

private val TIME = java.time.format.DateTimeFormatter.ofPattern("d MMM yyyy, h:mm a")

/** Server time (RFC 3339, UTC) in the phone's own time zone. */
fun localTime(iso: String): String = runCatching {
    java.time.OffsetDateTime.parse(iso).atZoneSameInstant(java.time.ZoneId.systemDefault()).format(TIME)
}.getOrElse { iso.replace('T', ' ').take(16) }
