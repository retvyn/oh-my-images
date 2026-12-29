package io.retvyn.ohmyimages

import android.content.ClipData
import android.content.ClipboardManager
import android.content.Context
import android.content.Intent
import android.os.Handler
import android.os.Looper
import android.webkit.JavascriptInterface

class AndroidBridge(
    private val context: Context,
    private val activeBaseUrlProvider: () -> String?,
    private val currentMainFrameUrlProvider: () -> String?,
    private val onOpenServerSettings: () -> Unit,
    private val onSetOverlayOpen: (Boolean) -> Unit,
) {
    private val mainHandler = Handler(Looper.getMainLooper())

    private fun isAuthorized(): Boolean =
        isOriginAuthorized(currentMainFrameUrlProvider(), activeBaseUrlProvider())

    @JavascriptInterface
    fun isAndroidApp(): Boolean = isAuthorized()

    @JavascriptInterface
    fun getAppVersion(): String {
        if (!isAuthorized()) return ""
        return BuildConfig.VERSION_NAME
    }

    @JavascriptInterface
    fun copyText(text: String?): Boolean {
        if (!isAuthorized() || text == null) return false
        return try {
            val cm = context.getSystemService(Context.CLIPBOARD_SERVICE) as? ClipboardManager
                ?: return false
            cm.setPrimaryClip(ClipData.newPlainText("Oh-My-Images", text))
            true
        } catch (_: Exception) {
            false
        }
    }

    @JavascriptInterface
    fun shareText(title: String?, text: String?): Boolean {
        if (!isAuthorized()) return false
        val shareBody = text?.takeIf { it.isNotEmpty() } ?: return false
        val shareTitle = title?.takeIf { it.isNotBlank() } ?: context.getString(R.string.app_name)
        mainHandler.post {
            try {
                val sendIntent = Intent(Intent.ACTION_SEND).apply {
                    type = "text/plain"
                    putExtra(Intent.EXTRA_SUBJECT, shareTitle)
                    putExtra(Intent.EXTRA_TEXT, shareBody)
                }
                val chooser = Intent.createChooser(sendIntent, shareTitle).apply {
                    addFlags(Intent.FLAG_ACTIVITY_NEW_TASK)
                }
                context.startActivity(chooser)
            } catch (_: Exception) {
                // Ignore if no share target exists
            }
        }
        return true
    }

    @JavascriptInterface
    fun openServerSettings() {
        if (!isAuthorized()) return
        mainHandler.post {
            onOpenServerSettings()
        }
    }

    @JavascriptInterface
    fun setOverlayOpen(open: Boolean) {
        if (!isAuthorized()) return
        mainHandler.post {
            onSetOverlayOpen(open)
        }
    }

    companion object {
        fun isOriginAuthorized(currentPageUrl: String?, activeBaseUrl: String?): Boolean {
            if (currentPageUrl.isNullOrBlank() || activeBaseUrl.isNullOrBlank()) return false
            return ServerStore.isSameOrigin(currentPageUrl, activeBaseUrl)
        }
    }
}
