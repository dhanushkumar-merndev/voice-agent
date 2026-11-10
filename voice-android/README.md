# Voice Desk (Android)

The staff app for the voice platform. Staff sign in with the username and
password their admin created under **Team**, switch **Online**, and accept
waiting calls. The app carries no audio: after Accept (or **Call a customer**)
the organisation's business number rings the staff member's own mobile as an
ordinary phone call, and the server bridges it to the customer. Recording,
transcript and summary appear under the call afterwards.

## What it does

- **Online switch**: keeps the desk connection open in a foreground service
  (ongoing notification) so offers arrive with the screen off.
- **Offers**: a ringing, full-screen call notification with Accept and Decline
  and a countdown. It closes when the call is taken, declined or moves on.
- **Call a customer**: rings your mobile first, then the customer, who sees
  the business number.
- **Calls**: recent calls with summary; tap one for transcript and recording.

## Build

Needs Android Studio's JDK (Java 21+; the system Java may be too new) and the
Android SDK (platform 36).

```sh
echo "sdk.dir=$HOME/Android/Sdk" > local.properties
JAVA_HOME=/opt/android-studio/jbr ./gradlew testDebugUnitTest assembleDebug
# → app/build/outputs/apk/debug/app-debug.apk
```

The debug build allows plain `http://` so it can reach a local backend (from
the emulator the host is `http://10.0.2.2:8080`). The release build allows
`https://` only.

## Signed release APK

```sh
keytool -genkeypair -v -keystore voice-desk.jks -alias desk -keyalg RSA -keysize 4096 -validity 10000
cat > keystore.properties <<'P'
storeFile=voice-desk.jks
storePassword=…
keyAlias=desk
keyPassword=…
P
JAVA_HOME=/opt/android-studio/jbr ./gradlew assembleRelease
# → app/build/outputs/apk/release/app-release.apk
```

Keep `voice-desk.jks` and its passwords safe: updates must be signed with the
same key. Both files are git-ignored.

## On the phone

1. Install the APK (allow installs from your file manager or browser).
2. Server address: the backend's HTTPS address (the same as `PUBLIC_BASE_URL`).
3. Allow notifications, and **Allow** running in the background when asked,
   so calls still arrive when the screen is off.
4. Some phones (Xiaomi, Oppo, Vivo, Samsung) also need *Autostart* or
   *Unrestricted battery* for Voice Desk in their own settings.
