package com.voiceagents.desk

import android.Manifest
import android.content.pm.PackageManager
import android.os.Build
import android.os.Bundle
import androidx.activity.ComponentActivity
import androidx.activity.compose.BackHandler
import androidx.activity.compose.setContent
import androidx.activity.enableEdgeToEdge
import androidx.activity.result.contract.ActivityResultContracts
import androidx.compose.material3.Surface
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.core.content.ContextCompat
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import com.voiceagents.desk.ui.CallScreen
import com.voiceagents.desk.ui.DeskTheme
import com.voiceagents.desk.ui.HomeScreen
import com.voiceagents.desk.ui.LoginScreen

/** Sign-in, the home screen and call details, switched by plain state. */
class MainActivity : ComponentActivity() {
    private val notifications = registerForActivityResult(ActivityResultContracts.RequestPermission()) {}

    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        enableEdgeToEdge()
        askForNotifications()
        val desk = desk
        setContent {
            DeskTheme {
                Surface {
                    var signedIn by rememberSaveable { mutableStateOf(desk.store.signedIn) }
                    var openCall by rememberSaveable { mutableStateOf<String?>(null) }
                    val signedOutTick by desk.signedOutTick.collectAsStateWithLifecycle()
                    LaunchedEffect(signedOutTick) {
                        if (signedOutTick > 0) {
                            signedIn = false
                            openCall = null
                        }
                    }
                    LaunchedEffect(signedIn) { if (signedIn) desk.start() }

                    val call = openCall
                    when {
                        !signedIn -> LoginScreen(desk) { signedIn = true }
                        call != null -> {
                            BackHandler { openCall = null }
                            CallScreen(desk, call) { openCall = null }
                        }
                        else -> HomeScreen(desk) { openCall = it }
                    }
                }
            }
        }
    }

    /** Offers arrive as notifications; Android 13+ asks the person first. */
    private fun askForNotifications() {
        if (Build.VERSION.SDK_INT >= 33 &&
            ContextCompat.checkSelfPermission(this, Manifest.permission.POST_NOTIFICATIONS) != PackageManager.PERMISSION_GRANTED
        ) {
            notifications.launch(Manifest.permission.POST_NOTIFICATIONS)
        }
    }
}
