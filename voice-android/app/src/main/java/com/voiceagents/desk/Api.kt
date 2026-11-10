package com.voiceagents.desk

import java.io.IOException
import java.util.concurrent.TimeUnit
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.withContext
import okhttp3.MediaType.Companion.toMediaType
import okhttp3.OkHttpClient
import okhttp3.Request
import okhttp3.RequestBody.Companion.toRequestBody
import org.json.JSONArray
import org.json.JSONObject

/** An API error with the server's message. */
class ApiException(val status: Int, message: String) : IOException(message)

data class CallRow(
    val id: String,
    val name: String,
    val number: String,
    val direction: String,
    val status: String,
    val handledBy: String?,
    val who: String?,
    val durationSecs: Int?,
    val createdAt: String,
    val summary: String?,
)

data class Turn(val role: String, val text: String)

data class CallDetail(
    val row: CallRow,
    val businessNumber: String?,
    val staffName: String?,
    val transcript: List<Turn>,
    val recordingUrl: String?,
    val inProgress: Boolean,
)

/** The voice backend's REST API (same endpoints as the web dashboard). */
class Api(private val server: String, private val token: String?) {
    private val base = server.trimEnd('/')

    private suspend fun send(method: String, path: String, body: JSONObject? = null): JSONObject = withContext(Dispatchers.IO) {
        val req = Request.Builder()
            .url("$base$path")
            .method(method, body?.toString()?.toRequestBody(JSON) ?: if (method == "GET") null else ByteArray(0).toRequestBody(null))
            .header("accept", "application/json")
            .apply { token?.let { header("authorization", "Bearer $it") } }
            .build()
        http.newCall(req).execute().use { res ->
            val text = res.body?.string().orEmpty()
            val json = runCatching { JSONObject(text) }.getOrNull() ?: JSONObject()
            if (!res.isSuccessful) {
                val msg = json.optJSONObject("error")?.optString("message")?.takeIf { it.isNotEmpty() }
                    ?: "HTTP ${res.code}"
                throw ApiException(res.code, msg)
            }
            json
        }
    }

    /** Returns the session token. */
    suspend fun login(username: String, password: String): String =
        send("POST", "/v1/auth/login", JSONObject().put("username", username).put("password", password).put("device", "android"))
            .getString("token")

    suspend fun logout() {
        runCatching { send("POST", "/v1/auth/logout") }
    }

    suspend fun me(): JSONObject = send("GET", "/v1/me")

    /** One-time desk ticket: (socket URL, has a mobile number). */
    suspend fun ticket(): Pair<String, Boolean> {
        val t = send("POST", "/v1/desk/ticket")
        return t.getString("url") to t.optBoolean("has_phone", true)
    }

    suspend fun dial(to: String, name: String): String =
        send("POST", "/v1/desk/calls", JSONObject().put("to", to).put("name", name)).getString("call_id")

    suspend fun hangup(callId: String) {
        send("POST", "/v1/calls/$callId/hangup")
    }

    suspend fun calls(limit: Int = 30): List<CallRow> =
        send("GET", "/v1/calls?limit=$limit").optJSONArray("calls").objects().map(::row)

    suspend fun call(id: String): CallDetail {
        val o = send("GET", "/v1/calls/$id")
        val fields = o.optJSONObject("extracted_fields")
        val summary = fields?.optString("summary")?.takeIf { it.isNotEmpty() }
        val transcript = o.optJSONArray("transcript").objects()
            .filter { it.optString("role") != "tool" }
            .map { Turn(it.optString("role"), it.optString("text")) }
        val r = row(o).copy(summary = summary, name = fields?.optString("name")?.takeIf { it.isNotEmpty() } ?: row(o).name)
        return CallDetail(
            row = r,
            businessNumber = o.opt("business_number") as? String,
            staffName = o.opt("staff_name") as? String,
            transcript = transcript,
            recordingUrl = o.opt("recording_url") as? String,
            inProgress = o.optBoolean("in_progress"),
        )
    }

    private fun row(o: JSONObject) = CallRow(
        id = o.optString("call_id"),
        name = o.optString("lead_name"),
        number = o.optString("to"),
        direction = o.optString("direction", "outbound"),
        status = o.optString("status"),
        handledBy = o.opt("handled_by") as? String,
        who = (o.opt("staff_name") as? String) ?: (o.opt("agent_name") as? String),
        durationSecs = if (o.isNull("duration_secs")) null else o.optInt("duration_secs"),
        createdAt = o.optString("created_at"),
        summary = o.opt("summary") as? String,
    )

    companion object {
        private val JSON = "application/json".toMediaType()
        val http: OkHttpClient = OkHttpClient.Builder()
            .connectTimeout(10, TimeUnit.SECONDS)
            .readTimeout(30, TimeUnit.SECONDS)
            .pingInterval(20, TimeUnit.SECONDS)
            .build()
    }
}

private fun JSONArray?.objects(): List<JSONObject> =
    if (this == null) emptyList() else (0 until length()).mapNotNull { optJSONObject(it) }
