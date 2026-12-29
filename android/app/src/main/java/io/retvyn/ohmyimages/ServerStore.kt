package io.retvyn.ohmyimages

import android.content.Context
import android.content.SharedPreferences
import org.json.JSONArray
import org.json.JSONObject
import java.net.URI
import java.util.Locale
import java.util.UUID

data class ServerProfile(
    val id: String,
    val label: String,
    val baseUrl: String,
    val lastConnectedAt: Long,
)

class ServerStore(private val prefs: SharedPreferences) {

    constructor(context: Context) : this(
        context.applicationContext.getSharedPreferences(PREFS_NAME, Context.MODE_PRIVATE),
    )

    fun listProfiles(): List<ServerProfile> {
        val raw = prefs.getString(KEY_PROFILES, null) ?: return emptyList()
        return try {
            val arr = JSONArray(raw)
            buildList {
                for (i in 0 until arr.length()) {
                    val obj = arr.optJSONObject(i) ?: continue
                    val id = obj.optString("id", "").trim()
                    val baseUrl = obj.optString("baseUrl", "").trim()
                    val label = obj.optString("label", "").trim()
                    val lastConnectedAt = obj.optLong("lastConnectedAt", 0L)
                    if (id.isNotEmpty() && normalizeAndValidateUrl(baseUrl).isSuccess) {
                        add(
                            ServerProfile(
                                id = id,
                                label = label.ifEmpty { defaultLabelForUrl(baseUrl) },
                                baseUrl = normalizeAndValidateUrl(baseUrl).getOrThrow(),
                                lastConnectedAt = lastConnectedAt,
                            ),
                        )
                    }
                }
            }.sortedByDescending { it.lastConnectedAt }
        } catch (_: Exception) {
            emptyList()
        }
    }

    fun getActiveProfile(): ServerProfile? {
        val profiles = listProfiles()
        if (profiles.isEmpty()) return null
        val activeId = prefs.getString(KEY_ACTIVE_ID, null)
        return profiles.firstOrNull { it.id == activeId } ?: profiles.first()
    }

    fun saveAndActivate(
        rawUrl: String,
        label: String? = null,
        nowMs: Long = System.currentTimeMillis(),
    ): Result<ServerProfile> {
        val normalized = normalizeAndValidateUrl(rawUrl).getOrElse { return Result.failure(it) }
        val cleanLabel = label?.trim()?.takeIf { it.isNotEmpty() } ?: defaultLabelForUrl(normalized)
        val existing = listProfiles().toMutableList()
        val matchIdx = existing.indexOfFirst { it.baseUrl.equals(normalized, ignoreCase = true) }
        val profile = if (matchIdx >= 0) {
            val prev = existing[matchIdx]
            val updated = prev.copy(
                label = if (label.isNullOrBlank()) prev.label else cleanLabel,
                baseUrl = normalized,
                lastConnectedAt = nowMs,
            )
            existing[matchIdx] = updated
            updated
        } else {
            val created = ServerProfile(
                id = UUID.randomUUID().toString(),
                label = cleanLabel,
                baseUrl = normalized,
                lastConnectedAt = nowMs,
            )
            existing.add(created)
            created
        }
        writeProfiles(existing, profile.id)
        return Result.success(profile)
    }

    fun setActive(id: String, nowMs: Long = System.currentTimeMillis()): ServerProfile? {
        val existing = listProfiles().toMutableList()
        val idx = existing.indexOfFirst { it.id == id }
        if (idx < 0) return null
        val updated = existing[idx].copy(lastConnectedAt = nowMs)
        existing[idx] = updated
        writeProfiles(existing, updated.id)
        return updated
    }

    fun deleteProfile(id: String): List<ServerProfile> {
        val remaining = listProfiles().filterNot { it.id == id }
        val currentActive = prefs.getString(KEY_ACTIVE_ID, null)
        val nextActive = if (currentActive == id) remaining.firstOrNull()?.id else currentActive
        writeProfiles(remaining, nextActive)
        return remaining.sortedByDescending { it.lastConnectedAt }
    }

    fun clearAll() {
        prefs.edit().remove(KEY_PROFILES).remove(KEY_ACTIVE_ID).apply()
    }

    private fun writeProfiles(profiles: List<ServerProfile>, activeId: String?) {
        val arr = JSONArray()
        profiles.sortedByDescending { it.lastConnectedAt }.forEach { p ->
            arr.put(
                JSONObject().apply {
                    put("id", p.id)
                    put("label", p.label)
                    put("baseUrl", p.baseUrl)
                    put("lastConnectedAt", p.lastConnectedAt)
                },
            )
        }
        prefs.edit().apply {
            putString(KEY_PROFILES, arr.toString())
            if (activeId != null) {
                putString(KEY_ACTIVE_ID, activeId)
            } else {
                remove(KEY_ACTIVE_ID)
            }
        }.apply()
    }

    companion object {
        const val PREFS_NAME = "omi_server_store"
        private const val KEY_PROFILES = "profiles_json"
        private const val KEY_ACTIVE_ID = "active_profile_id"

        fun normalizeAndValidateUrl(rawUrl: String): Result<String> {
            val trimmed = rawUrl.trim()
            if (trimmed.isEmpty()) {
                return Result.failure(IllegalArgumentException("Server URL cannot be empty"))
            }
            if (trimmed.any { it.isWhitespace() }) {
                return Result.failure(IllegalArgumentException("Server URL cannot contain whitespace"))
            }
            val uri = try {
                URI(trimmed)
            } catch (e: Exception) {
                return Result.failure(IllegalArgumentException("Invalid URL syntax: ${e.message}"))
            }
            val scheme = uri.scheme?.lowercase(Locale.ROOT)
                ?: return Result.failure(IllegalArgumentException("URL scheme must be http:// or https://"))
            if (scheme != "http" && scheme != "https") {
                return Result.failure(IllegalArgumentException("Unsupported URL scheme: $scheme"))
            }
            if (!uri.rawUserInfo.isNullOrEmpty()) {
                return Result.failure(IllegalArgumentException("Embedded credentials in URL are not allowed"))
            }
            if (uri.rawQuery != null || uri.rawFragment != null) {
                return Result.failure(IllegalArgumentException("Base server URL must not include query or fragment"))
            }
            val host = uri.host?.lowercase(Locale.ROOT)
                ?: return Result.failure(IllegalArgumentException("Server URL must contain a valid host"))
            if (host.isBlank()) {
                return Result.failure(IllegalArgumentException("Server URL host cannot be blank"))
            }
            if (uri.rawAuthority?.endsWith(":") == true) {
                return Result.failure(IllegalArgumentException("Server URL port cannot be empty"))
            }
            if (uri.port == 0 || uri.port > 65_535) {
                return Result.failure(IllegalArgumentException("Invalid port in server URL: ${uri.port}"))
            }
            val effectivePort = when {
                uri.port < 0 -> null
                scheme == "http" && uri.port == 80 -> null
                scheme == "https" && uri.port == 443 -> null
                else -> uri.port
            }
            val hostPart = if (effectivePort != null) "$host:$effectivePort" else host
            val rawPath = uri.rawPath ?: ""
            val cleanPath = rawPath.trimEnd('/')
            val normalizedPath = if (cleanPath.isEmpty()) "" else cleanPath
            return Result.success("$scheme://$hostPart$normalizedPath")
        }

        fun defaultLabelForUrl(normalizedUrl: String): String {
            return try {
                val uri = URI(normalizedUrl)
                val host = uri.host ?: return normalizedUrl
                val port = uri.port
                if (port > 0) "$host:$port" else host
            } catch (_: Exception) {
                normalizedUrl
            }
        }

        fun isSameOrigin(urlA: String, urlB: String): Boolean {
            return try {
                val a = URI(urlA)
                val b = URI(urlB)
                val schemeA = a.scheme?.lowercase(Locale.ROOT) ?: return false
                val schemeB = b.scheme?.lowercase(Locale.ROOT) ?: return false
                if (schemeA != schemeB) return false
                val hostA = a.host?.lowercase(Locale.ROOT) ?: return false
                val hostB = b.host?.lowercase(Locale.ROOT) ?: return false
                if (hostA != hostB) return false
                effectivePort(schemeA, a.port) == effectivePort(schemeB, b.port)
            } catch (_: Exception) {
                false
            }
        }

        private fun effectivePort(scheme: String, port: Int): Int {
            if (port > 0) return port
            return when (scheme) {
                "http" -> 80
                "https" -> 443
                else -> -1
            }
        }
    }
}
