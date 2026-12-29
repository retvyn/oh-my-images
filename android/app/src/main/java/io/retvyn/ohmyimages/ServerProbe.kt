package io.retvyn.ohmyimages

import org.json.JSONObject
import java.io.BufferedReader
import java.io.InputStreamReader
import java.net.HttpURLConnection
import java.net.URL

data class HealthStatus(
    val statusCode: Int,
    val status: String,
    val version: String,
    val installed: Boolean,
    val draining: Boolean,
    val dbHealthy: Boolean,
)

data class PublicConfigSummary(
    val installed: Boolean,
    val siteTitle: String?,
)

data class ServerProbeResult(
    val reachable: Boolean,
    val healthy: Boolean,
    val baseUrl: String,
    val version: String?,
    val installed: Boolean?,
    val siteTitle: String?,
    val errorMessage: String?,
)

class ServerProbe(
    private val connectTimeoutMs: Int = 5_000,
    private val readTimeoutMs: Int = 8_000,
) {

    fun probe(rawUrl: String): ServerProbeResult {
        val baseUrl = ServerStore.normalizeAndValidateUrl(rawUrl).getOrElse { err ->
            return ServerProbeResult(
                reachable = false,
                healthy = false,
                baseUrl = rawUrl.trim(),
                version = null,
                installed = null,
                siteTitle = null,
                errorMessage = err.message ?: "Invalid server URL",
            )
        }

        val healthResp = httpGet("$baseUrl/healthz").getOrElse { err ->
            return ServerProbeResult(
                reachable = false,
                healthy = false,
                baseUrl = baseUrl,
                version = null,
                installed = null,
                siteTitle = null,
                errorMessage = err.message ?: "Failed to reach /healthz",
            )
        }
        val health = parseHealthz(healthResp.first, healthResp.second).getOrElse { err ->
            return ServerProbeResult(
                reachable = false,
                healthy = false,
                baseUrl = baseUrl,
                version = null,
                installed = null,
                siteTitle = null,
                errorMessage = err.message ?: "Invalid /healthz response",
            )
        }

        val configResp = httpGet("$baseUrl/api/v1/configs").getOrElse { err ->
            return ServerProbeResult(
                reachable = false,
                healthy = false,
                baseUrl = baseUrl,
                version = health.version,
                installed = health.installed,
                siteTitle = null,
                errorMessage = err.message ?: "Failed to reach /api/v1/configs",
            )
        }
        val config = parsePublicConfigs(configResp.first, configResp.second).getOrElse { err ->
            return ServerProbeResult(
                reachable = false,
                healthy = false,
                baseUrl = baseUrl,
                version = health.version,
                installed = health.installed,
                siteTitle = null,
                errorMessage = err.message ?: "Not a valid Oh-My-Images server (/api/v1/configs)",
            )
        }

        val healthy = health.statusCode in 200..299 &&
            health.status.equals("ok", ignoreCase = true) &&
            !health.draining
        val errMsg = if (!healthy) {
            "status=${health.status}, db_healthy=${health.dbHealthy}, draining=${health.draining}"
        } else {
            null
        }
        return ServerProbeResult(
            reachable = true,
            healthy = healthy,
            baseUrl = baseUrl,
            version = health.version,
            installed = config.installed,
            siteTitle = config.siteTitle,
            errorMessage = errMsg,
        )
    }

    private fun httpGet(urlString: String): Result<Pair<Int, String>> {
        var conn: HttpURLConnection? = null
        return try {
            val url = URL(urlString)
            conn = (url.openConnection() as HttpURLConnection).apply {
                requestMethod = "GET"
                connectTimeout = connectTimeoutMs
                readTimeout = readTimeoutMs
                instanceFollowRedirects = true
                setRequestProperty("Accept", "application/json")
            }
            val code = conn.responseCode
            val stream = if (code >= 400) conn.errorStream else conn.inputStream
            val body = if (stream != null) {
                BufferedReader(InputStreamReader(stream, Charsets.UTF_8)).use { it.readText() }
            } else {
                ""
            }
            Result.success(code to body)
        } catch (e: Exception) {
            Result.failure(e)
        } finally {
            conn?.disconnect()
        }
    }

    companion object {
        fun parseHealthz(statusCode: Int, body: String): Result<HealthStatus> {
            if (statusCode !in 200..599) {
                return Result.failure(IllegalStateException("Unexpected HTTP status $statusCode"))
            }
            return try {
                val json = JSONObject(body)
                val payload = json.optJSONObject("data") ?: json
                val status = payload.optString("status", "").trim()
                if (status.isEmpty()) {
                    return Result.failure(IllegalArgumentException("Missing 'status' in /healthz"))
                }
                Result.success(
                    HealthStatus(
                        statusCode = statusCode,
                        status = status,
                        version = payload.optString("version", "unknown"),
                        installed = payload.optBoolean("installed", false),
                        draining = payload.optBoolean("draining", false),
                        dbHealthy = payload.optBoolean("db_healthy", true),
                    ),
                )
            } catch (e: Exception) {
                Result.failure(IllegalArgumentException("Malformed /healthz JSON: ${e.message}"))
            }
        }

        fun parsePublicConfigs(statusCode: Int, body: String): Result<PublicConfigSummary> {
            if (statusCode !in 200..299) {
                return Result.failure(IllegalStateException("/api/v1/configs returned HTTP $statusCode"))
            }
            return try {
                val json = JSONObject(body)
                val payload = json.optJSONObject("data") ?: json
                if (!payload.has("installed") || payload.get("installed") !is Boolean) {
                    return Result.failure(IllegalArgumentException("Missing boolean 'installed' in /api/v1/configs"))
                }
                val installed = payload.getBoolean("installed")
                val siteTitle = payload.optJSONObject("site")
                    ?.optString("title", "")
                    ?.trim()
                    ?.takeIf { it.isNotEmpty() }
                Result.success(PublicConfigSummary(installed = installed, siteTitle = siteTitle))
            } catch (e: Exception) {
                Result.failure(IllegalArgumentException("Malformed /api/v1/configs JSON: ${e.message}"))
            }
        }
    }
}
