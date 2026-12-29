package io.retvyn.ohmyimages

import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test
import java.io.BufferedReader
import java.io.InputStreamReader
import java.net.InetAddress
import java.net.ServerSocket
import java.util.concurrent.Executors

class ServerProbeTest {

    @Test
    fun parseHealthz_handlesOkDegradedAndMalformedPayloads() {
        val ok = ServerProbe.parseHealthz(
            200,
            """{"status":"ok","version":"0.2.0","installed":true,"draining":false,"db_healthy":true}""",
        ).getOrThrow()
        assertEquals("ok", ok.status)
        assertEquals("0.2.0", ok.version)
        assertTrue(ok.installed)
        assertFalse(ok.draining)
        assertTrue(ok.dbHealthy)

        val degraded = ServerProbe.parseHealthz(
            503,
            """{"status":"degraded","version":"0.2.0","installed":true,"draining":false,"db_healthy":false}""",
        ).getOrThrow()
        assertEquals(503, degraded.statusCode)
        assertEquals("degraded", degraded.status)
        assertFalse(degraded.dbHealthy)

        assertTrue(ServerProbe.parseHealthz(200, "{}").isFailure)
        assertTrue(ServerProbe.parseHealthz(200, "not-json").isFailure)
    }

    @Test
    fun parsePublicConfigs_validatesInstalledBooleanAndSiteTitle() {
        val cfg = ServerProbe.parsePublicConfigs(
            200,
            """{"installed":true,"site":{"title":"My Gallery","subtitle":"Cloud"}}""",
        ).getOrThrow()
        assertTrue(cfg.installed)
        assertEquals("My Gallery", cfg.siteTitle)

        val uninstalled = ServerProbe.parsePublicConfigs(
            200,
            """{"installed":false}""",
        ).getOrThrow()
        assertFalse(uninstalled.installed)
        assertNull(uninstalled.siteTitle)

        assertTrue(ServerProbe.parsePublicConfigs(404, "{}").isFailure)
        assertTrue(ServerProbe.parsePublicConfigs(200, """{"site":{"title":"No installed"}}""").isFailure)
        assertTrue(ServerProbe.parsePublicConfigs(200, """{"installed":"yes"}""").isFailure)
    }

    @Test
    fun parseEnvelopedPayloads_unwrapsApiSuccessEnvelopeData() {
        val wrappedHealth = ServerProbe.parseHealthz(
            200,
            """{"status":"success","message":"ok","data":{"status":"ok","version":"0.9.1","installed":true,"draining":false,"db_healthy":true}}""",
        ).getOrThrow()
        assertEquals("ok", wrappedHealth.status)
        assertEquals("0.9.1", wrappedHealth.version)
        assertTrue(wrappedHealth.installed)
        assertFalse(wrappedHealth.draining)
        assertTrue(wrappedHealth.dbHealthy)

        val wrappedDegraded = ServerProbe.parseHealthz(
            503,
            """{"status":"success","message":"ok","data":{"status":"degraded","version":"0.9.1","installed":true,"draining":false,"db_healthy":false}}""",
        ).getOrThrow()
        assertEquals(503, wrappedDegraded.statusCode)
        assertEquals("degraded", wrappedDegraded.status)
        assertFalse(wrappedDegraded.dbHealthy)

        val wrappedConfig = ServerProbe.parsePublicConfigs(
            200,
            """{"status":"success","message":"ok","data":{"installed":true,"site":{"title":"MuMu Gallery"},"user":null}}""",
        ).getOrThrow()
        assertTrue(wrappedConfig.installed)
        assertEquals("MuMu Gallery", wrappedConfig.siteTitle)

        val wrappedUninstalled = ServerProbe.parsePublicConfigs(
            200,
            """{"status":"success","message":"ok","data":{"installed":false,"site":{"title":"Oh-My-Images"},"user":null}}""",
        ).getOrThrow()
        assertFalse(wrappedUninstalled.installed)
        assertEquals("Oh-My-Images", wrappedUninstalled.siteTitle)
    }

    @Test
    fun probe_liveLoopbackWrappedServerReturnsCombinedHealthAndConfig() {
        withTinyHttpServer(
            mapOf(
                "/healthz" to (200 to """{"status":"success","message":"ok","data":{"status":"ok","version":"2.1.0","installed":true,"draining":false,"db_healthy":true}}"""),
                "/api/v1/configs" to (200 to """{"status":"success","message":"ok","data":{"installed":true,"site":{"title":"Production OMI"},"user":null}}"""),
            ),
        ) { port ->
            val probe = ServerProbe(connectTimeoutMs = 2000, readTimeoutMs = 2000)
            val res = probe.probe("http://127.0.0.1:$port/")
            assertTrue(res.reachable)
            assertTrue(res.healthy)
            assertEquals("2.1.0", res.version)
            assertEquals(true, res.installed)
            assertEquals("Production OMI", res.siteTitle)
            assertNull(res.errorMessage)
        }
    }

    @Test
    fun probe_liveLoopbackServerReturnsCombinedHealthAndConfig() {
        withTinyHttpServer(
            mapOf(
                "/healthz" to (200 to """{"status":"ok","version":"1.4.0","installed":true,"draining":false,"db_healthy":true}"""),
                "/api/v1/configs" to (200 to """{"installed":true,"site":{"title":"Studio OMI"}}"""),
            ),
        ) { port ->
            val probe = ServerProbe(connectTimeoutMs = 2000, readTimeoutMs = 2000)
            val res = probe.probe("http://127.0.0.1:$port/")
            assertTrue(res.reachable)
            assertTrue(res.healthy)
            assertEquals("1.4.0", res.version)
            assertEquals(true, res.installed)
            assertEquals("Studio OMI", res.siteTitle)
            assertNull(res.errorMessage)
        }
    }

    @Test
    fun probe_rejectsNonOmiServerMissingConfigsEndpoint() {
        withTinyHttpServer(
            mapOf(
                "/healthz" to (200 to """{"status":"ok","version":"1.0.0","installed":true,"draining":false,"db_healthy":true}"""),
                "/api/v1/configs" to (404 to "Not Found"),
            ),
        ) { port ->
            val probe = ServerProbe(connectTimeoutMs = 2000, readTimeoutMs = 2000)
            val res = probe.probe("http://127.0.0.1:$port")
            assertFalse(res.reachable)
            assertFalse(res.healthy)
            assertTrue(res.errorMessage?.contains("404") == true)
        }
    }

    private fun withTinyHttpServer(
        routes: Map<String, Pair<Int, String>>,
        block: (port: Int) -> Unit,
    ) {
        val server = ServerSocket(0, 8, InetAddress.getByName("127.0.0.1"))
        val pool = Executors.newCachedThreadPool()
        val worker = Thread {
            while (!server.isClosed) {
                val sock = try {
                    server.accept()
                } catch (_: Exception) {
                    break
                }
                pool.execute {
                    sock.use { s ->
                        val reader = BufferedReader(InputStreamReader(s.getInputStream(), Charsets.UTF_8))
                        val requestLine = reader.readLine() ?: return@use
                        while (true) {
                            val line = reader.readLine() ?: break
                            if (line.isEmpty()) break
                        }
                        val path = requestLine.split(' ').getOrNull(1) ?: "/"
                        val (code, body) = routes[path] ?: (404 to "Not Found")
                        val bytes = body.toByteArray(Charsets.UTF_8)
                        val statusText = if (code == 200) "OK" else "Error"
                        val header = buildString {
                            append("HTTP/1.1 $code $statusText\r\n")
                            append("Content-Type: application/json; charset=utf-8\r\n")
                            append("Content-Length: ${bytes.size}\r\n")
                            append("Connection: close\r\n\r\n")
                        }
                        s.getOutputStream().use { out ->
                            out.write(header.toByteArray(Charsets.US_ASCII))
                            out.write(bytes)
                            out.flush()
                        }
                    }
                }
            }
        }
        worker.isDaemon = true
        worker.start()
        try {
            block(server.localPort)
        } finally {
            server.close()
            pool.shutdownNow()
        }
    }
}
