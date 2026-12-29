package io.retvyn.ohmyimages

import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test

class OmiWebViewRoutingTest {

    private val baseUrl = "https://img.example.com"

    @Test
    fun decideNavigation_keepsSameOriginPostAndOAuthInWebView() {
        assertEquals(
            OmiWebViewClient.NavDecision.ALLOW_IN_WEBVIEW,
            OmiWebViewClient.decideNavigation(
                targetUrl = "https://img.example.com/api/v1/admin/exports/exp_1/download",
                method = "GET",
                isForMainFrame = true,
                activeBaseUrl = baseUrl,
                currentPageUrl = "https://img.example.com/admin/exports",
                oauthFlowActive = false,
            ),
        )

        // External POST form (e.g. submitGatewayFormHtml) stays inside WebView
        assertEquals(
            OmiWebViewClient.NavDecision.ALLOW_IN_WEBVIEW,
            OmiWebViewClient.decideNavigation(
                targetUrl = "https://pay.gateway.example/checkout",
                method = "POST",
                isForMainFrame = true,
                activeBaseUrl = baseUrl,
                currentPageUrl = "https://img.example.com/billing",
                oauthFlowActive = false,
            ),
        )

        // OAuth provider redirect stays inside WebView
        assertEquals(
            OmiWebViewClient.NavDecision.ALLOW_IN_WEBVIEW,
            OmiWebViewClient.decideNavigation(
                targetUrl = "https://github.com/login/oauth/authorize?client_id=abc",
                method = "GET",
                isForMainFrame = true,
                activeBaseUrl = baseUrl,
                currentPageUrl = "https://img.example.com/api/v1/oauth/github/redirect",
                oauthFlowActive = true,
            ),
        )

        // OAuth redirect_uri back to our origin stays inside WebView
        assertEquals(
            OmiWebViewClient.NavDecision.ALLOW_IN_WEBVIEW,
            OmiWebViewClient.decideNavigation(
                targetUrl = "https://accounts.google.com/o/oauth2/v2/auth?redirect_uri=https%3A%2F%2Fimg.example.com%2Fapi%2Fv1%2Foauth%2Fcallback",
                method = "GET",
                isForMainFrame = true,
                activeBaseUrl = baseUrl,
                currentPageUrl = "https://img.example.com/login",
                oauthFlowActive = false,
            ),
        )
    }

    @Test
    fun decideNavigation_opensExternalGetLinksAndBlocksUnsafeSchemes() {
        assertEquals(
            OmiWebViewClient.NavDecision.OPEN_EXTERNAL_BROWSER,
            OmiWebViewClient.decideNavigation(
                targetUrl = "https://docs.example.org/help",
                method = "GET",
                isForMainFrame = true,
                activeBaseUrl = baseUrl,
                currentPageUrl = "https://img.example.com/",
                oauthFlowActive = false,
            ),
        )

        assertEquals(
            OmiWebViewClient.NavDecision.HANDLE_NON_HTTP_INTENT,
            OmiWebViewClient.decideNavigation(
                targetUrl = "mailto:admin@example.com",
                method = "GET",
                isForMainFrame = true,
                activeBaseUrl = baseUrl,
                currentPageUrl = "https://img.example.com/",
                oauthFlowActive = false,
            ),
        )

        assertEquals(
            OmiWebViewClient.NavDecision.BLOCK,
            OmiWebViewClient.decideNavigation(
                targetUrl = "javascript:alert(1)",
                method = "GET",
                isForMainFrame = true,
                activeBaseUrl = baseUrl,
                currentPageUrl = "https://img.example.com/",
                oauthFlowActive = false,
            ),
        )
    }

    @Test
    fun downloadHelper_guardsHttpAndHttpsUrlsOnly() {
        assertTrue(DownloadHelper.isSupportedHttpUrl("https://img.example.com/export.zip"))
        assertTrue(DownloadHelper.isSupportedHttpUrl("HTTP://10.0.2.2:8080/file.png"))
        assertFalse(DownloadHelper.isSupportedHttpUrl("blob:https://img.example.com/123"))
        assertFalse(DownloadHelper.isSupportedHttpUrl("data:image/png;base64,AAAA"))
        assertFalse(DownloadHelper.isSupportedHttpUrl("file:///etc/passwd"))
    }

    @Test
    fun downloadHelper_attachesCookiesOnlyForSameOriginDownloads() {
        assertTrue(
            DownloadHelper.shouldAttachCookies(
                "https://img.example.com/api/v1/admin/exports/exp_1/download",
                "https://img.example.com",
            ),
        )
        assertTrue(
            DownloadHelper.shouldAttachCookies(
                "https://img.example.com:443/i/abc.png",
                "https://img.example.com",
            ),
        )
        assertFalse(
            DownloadHelper.shouldAttachCookies(
                "https://img.example.com:8443/i/abc.png",
                "https://img.example.com",
            ),
        )
        assertFalse(
            DownloadHelper.shouldAttachCookies(
                "https://cdn.other.example/export.zip",
                "https://img.example.com",
            ),
        )
        assertFalse(
            DownloadHelper.shouldAttachCookies(
                "blob:https://img.example.com/123",
                "https://img.example.com",
            ),
        )
        assertFalse(
            DownloadHelper.shouldAttachCookies(
                "https://img.example.com/export.zip",
                null,
            ),
        )
    }

    @Test
    fun androidBridge_authorizesSameOriginOnly() {
        assertTrue(
            AndroidBridge.isOriginAuthorized(
                "https://img.example.com/photos",
                "https://img.example.com",
            ),
        )
        assertTrue(
            AndroidBridge.isOriginAuthorized(
                "http://127.0.0.1:8080/admin",
                "http://127.0.0.1:8080",
            ),
        )
        assertFalse(
            AndroidBridge.isOriginAuthorized(
                "https://github.com/login/oauth/authorize",
                "https://img.example.com",
            ),
        )
        assertFalse(
            AndroidBridge.isOriginAuthorized(
                "https://pay.gateway.example/checkout",
                "https://img.example.com",
            ),
        )
        assertFalse(
            AndroidBridge.isOriginAuthorized(
                "http://127.0.0.1:8081/evil",
                "http://127.0.0.1:8080",
            ),
        )
        assertFalse(AndroidBridge.isOriginAuthorized(null, "https://img.example.com"))
        assertFalse(AndroidBridge.isOriginAuthorized("about:blank", "https://img.example.com"))
    }
}
