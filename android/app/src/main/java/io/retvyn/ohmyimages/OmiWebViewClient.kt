package io.retvyn.ohmyimages

import android.content.Context
import android.content.Intent
import android.graphics.Bitmap
import android.net.Uri
import android.net.http.SslError
import android.webkit.RenderProcessGoneDetail
import android.webkit.SslErrorHandler
import android.webkit.WebResourceError
import android.webkit.WebResourceRequest
import android.webkit.WebView
import android.webkit.WebViewClient
import androidx.browser.customtabs.CustomTabsIntent
import com.google.android.material.dialog.MaterialAlertDialogBuilder
import java.net.URI
import java.net.URLDecoder
import java.util.Locale

class OmiWebViewClient(
    private val context: Context,
    private val activeBaseUrlProvider: () -> String?,
    private val onPageLoadingChanged: (Boolean) -> Unit,
    private val onMainFrameError: (url: String, message: String) -> Unit,
    private val onMainFrameLoaded: (url: String) -> Unit,
    private val onRenderProcessCrashed: () -> Unit,
) : WebViewClient() {

    enum class NavDecision {
        ALLOW_IN_WEBVIEW,
        OPEN_EXTERNAL_BROWSER,
        HANDLE_NON_HTTP_INTENT,
        BLOCK,
    }

    @Volatile
    private var oauthFlowActive: Boolean = false

    @Volatile
    var currentMainFrameUrl: String? = null

    fun resetSessionState() {
        oauthFlowActive = false
        currentMainFrameUrl = null
    }

    override fun shouldOverrideUrlLoading(view: WebView, request: WebResourceRequest): Boolean {
        val targetUri = request.url ?: return false
        val targetUrl = targetUri.toString()
        val activeBase = activeBaseUrlProvider()
        val currentUrl = view.url

        if (activeBase != null && isSameOriginOAuthStart(targetUrl, activeBase)) {
            oauthFlowActive = true
        }

        val decision = decideNavigation(
            targetUrl = targetUrl,
            method = request.method ?: "GET",
            isForMainFrame = request.isForMainFrame,
            activeBaseUrl = activeBase,
            currentPageUrl = currentUrl,
            oauthFlowActive = oauthFlowActive,
        )

        return when (decision) {
            NavDecision.ALLOW_IN_WEBVIEW -> {
                if (request.isForMainFrame) {
                    currentMainFrameUrl = targetUrl
                }
                false
            }
            NavDecision.OPEN_EXTERNAL_BROWSER -> {
                openExternalUrl(targetUri)
                true
            }
            NavDecision.HANDLE_NON_HTTP_INTENT -> {
                tryLaunchNonHttpIntent(targetUri)
                true
            }
            NavDecision.BLOCK -> true
        }
    }

    override fun onPageStarted(view: WebView, url: String?, favicon: Bitmap?) {
        super.onPageStarted(view, url, favicon)
        if (url != null) {
            currentMainFrameUrl = url
        }
        onPageLoadingChanged(true)
        val activeBase = activeBaseUrlProvider()
        if (url != null && activeBase != null && isSameOriginOAuthStart(url, activeBase)) {
            oauthFlowActive = true
        }
    }

    override fun onPageFinished(view: WebView, url: String?) {
        super.onPageFinished(view, url)
        if (url != null) {
            currentMainFrameUrl = url
        }
        onPageLoadingChanged(false)
        val activeBase = activeBaseUrlProvider()
        if (url != null && activeBase != null && ServerStore.isSameOrigin(url, activeBase)) {
            if (!isSameOriginOAuthStart(url, activeBase)) {
                oauthFlowActive = false
            }
            onMainFrameLoaded(url)
        } else if (url != null && url != "about:blank") {
            onMainFrameLoaded(url)
        }
    }

    override fun onReceivedError(
        view: WebView,
        request: WebResourceRequest,
        error: WebResourceError,
    ) {
        super.onReceivedError(view, request, error)
        if (!request.isForMainFrame) return
        val code = error.errorCode
        val desc = error.description?.toString().orEmpty()
        if (code == ERROR_UNSUPPORTED_SCHEME || desc.contains("ERR_ABORTED", ignoreCase = true)) {
            return
        }
        onPageLoadingChanged(false)
        onMainFrameError(
            request.url?.toString().orEmpty(),
            desc.ifBlank { "Network error ($code)" },
        )
    }

    override fun onReceivedSslError(
        view: WebView,
        handler: SslErrorHandler,
        error: SslError,
    ) {
        handler.cancel()
        onPageLoadingChanged(false)
        val failedUrl = error.url ?: activeBaseUrlProvider().orEmpty()
        MaterialAlertDialogBuilder(context)
            .setTitle(R.string.ssl_error_title)
            .setMessage(context.getString(R.string.ssl_error_message, failedUrl))
            .setPositiveButton(R.string.js_dialog_ok, null)
            .show()
        onMainFrameError(failedUrl, context.getString(R.string.ssl_error_title))
    }

    override fun onRenderProcessGone(view: WebView, detail: RenderProcessGoneDetail): Boolean {
        onRenderProcessCrashed()
        return true
    }

    private fun openExternalUrl(uri: Uri) {
        try {
            val customTabs = CustomTabsIntent.Builder()
                .setShowTitle(true)
                .build()
            customTabs.launchUrl(context, uri)
        } catch (_: Exception) {
            try {
                val intent = Intent(Intent.ACTION_VIEW, uri).apply {
                    addCategory(Intent.CATEGORY_BROWSABLE)
                    addFlags(Intent.FLAG_ACTIVITY_NEW_TASK)
                }
                context.startActivity(intent)
            } catch (_: Exception) {
                // No browser installed
            }
        }
    }

    private fun tryLaunchNonHttpIntent(uri: Uri) {
        try {
            val intent = Intent(Intent.ACTION_VIEW, uri).apply {
                addFlags(Intent.FLAG_ACTIVITY_NEW_TASK)
            }
            context.startActivity(intent)
        } catch (_: Exception) {
            // No handler available
        }
    }

    companion object {
        private val SAFE_NON_HTTP_SCHEMES = setOf("mailto", "tel", "sms")

        fun decideNavigation(
            targetUrl: String,
            method: String,
            isForMainFrame: Boolean,
            activeBaseUrl: String?,
            currentPageUrl: String?,
            oauthFlowActive: Boolean,
        ): NavDecision {
            val uri = try {
                URI(targetUrl)
            } catch (_: Exception) {
                return NavDecision.BLOCK
            }
            val scheme = uri.scheme?.lowercase(Locale.ROOT) ?: return NavDecision.BLOCK
            if (scheme != "http" && scheme != "https") {
                return if (scheme in SAFE_NON_HTTP_SCHEMES) {
                    NavDecision.HANDLE_NON_HTTP_INTENT
                } else {
                    NavDecision.BLOCK
                }
            }

            if (!isForMainFrame) {
                return NavDecision.ALLOW_IN_WEBVIEW
            }

            if (!method.equals("GET", ignoreCase = true)) {
                return NavDecision.ALLOW_IN_WEBVIEW
            }

            if (activeBaseUrl != null && ServerStore.isSameOrigin(targetUrl, activeBaseUrl)) {
                return NavDecision.ALLOW_IN_WEBVIEW
            }

            if (oauthFlowActive) {
                return NavDecision.ALLOW_IN_WEBVIEW
            }

            if (activeBaseUrl != null && currentPageUrl != null && isSameOriginOAuthStart(currentPageUrl, activeBaseUrl)) {
                return NavDecision.ALLOW_IN_WEBVIEW
            }

            if (activeBaseUrl != null && hasRedirectUriToOrigin(uri, activeBaseUrl)) {
                return NavDecision.ALLOW_IN_WEBVIEW
            }

            return NavDecision.OPEN_EXTERNAL_BROWSER
        }

        fun isSameOriginOAuthStart(url: String, activeBaseUrl: String): Boolean {
            if (!ServerStore.isSameOrigin(url, activeBaseUrl)) return false
            val path = try {
                URI(url).rawPath.orEmpty()
            } catch (_: Exception) {
                return false
            }
            return path.startsWith("/api/v1/oauth/") && !path.endsWith("/callback")
        }

        private fun hasRedirectUriToOrigin(uri: URI, activeBaseUrl: String): Boolean {
            val query = uri.rawQuery ?: return false
            for (pair in query.split('&')) {
                val eq = pair.indexOf('=')
                if (eq <= 0) continue
                val key = pair.substring(0, eq).lowercase(Locale.ROOT)
                if (key == "redirect_uri" || key == "callback" || key == "return_url") {
                    val decoded = try {
                        URLDecoder.decode(pair.substring(eq + 1), "UTF-8")
                    } catch (_: Exception) {
                        continue
                    }
                    if (ServerStore.isSameOrigin(decoded, activeBaseUrl)) {
                        return true
                    }
                }
            }
            return false
        }
    }
}
