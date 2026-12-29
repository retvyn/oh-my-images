package io.retvyn.ohmyimages

import android.Manifest
import android.app.DownloadManager
import android.content.Context
import android.content.pm.PackageManager
import android.net.Uri
import android.os.Build
import android.os.Environment
import android.webkit.CookieManager
import android.webkit.DownloadListener
import android.webkit.URLUtil
import android.widget.Toast
import androidx.core.content.ContextCompat

class DownloadHelper(
    private val context: Context,
    private val activeBaseUrlProvider: () -> String?,
    private val requestStoragePermission: (PendingDownload) -> Unit,
) : DownloadListener {

    data class PendingDownload(
        val url: String,
        val userAgent: String,
        val contentDisposition: String,
        val mimeType: String,
    )

    override fun onDownloadStart(
        url: String?,
        userAgent: String?,
        contentDisposition: String?,
        mimeType: String?,
        contentLength: Long,
    ) {
        val rawUrl = url?.trim().orEmpty()
        if (!isSupportedHttpUrl(rawUrl)) {
            Toast.makeText(context, R.string.download_ignored, Toast.LENGTH_SHORT).show()
            return
        }

        val item = PendingDownload(
            url = rawUrl,
            userAgent = userAgent.orEmpty(),
            contentDisposition = contentDisposition.orEmpty(),
            mimeType = mimeType.orEmpty(),
        )

        if (needsLegacyStoragePermission() && !hasLegacyStoragePermission()) {
            requestStoragePermission(item)
            return
        }

        enqueue(item)
    }

    fun enqueue(item: PendingDownload) {
        if (!isSupportedHttpUrl(item.url)) return
        try {
            val uri = Uri.parse(item.url)
            val safeMime = item.mimeType.takeIf { it.isNotBlank() && it != "application/octet-stream" }
            val fileName = URLUtil.guessFileName(item.url, item.contentDisposition, safeMime)
            val request = DownloadManager.Request(uri).apply {
                if (item.mimeType.isNotBlank()) {
                    setMimeType(item.mimeType)
                }
                if (shouldAttachCookies(item.url, activeBaseUrlProvider())) {
                    val cookies = CookieManager.getInstance().getCookie(item.url)
                    if (!cookies.isNullOrBlank()) {
                        addRequestHeader("Cookie", cookies)
                    }
                }
                if (item.userAgent.isNotBlank()) {
                    addRequestHeader("User-Agent", item.userAgent)
                }
                setTitle(fileName)
                setDescription(context.getString(R.string.app_name))
                setNotificationVisibility(DownloadManager.Request.VISIBILITY_VISIBLE_NOTIFY_COMPLETED)
                setDestinationInExternalPublicDir(Environment.DIRECTORY_DOWNLOADS, fileName)
            }
            val dm = context.getSystemService(Context.DOWNLOAD_SERVICE) as? DownloadManager
                ?: return
            dm.enqueue(request)
            Toast.makeText(
                context,
                context.getString(R.string.download_started, fileName),
                Toast.LENGTH_SHORT,
            ).show()
        } catch (_: Exception) {
            Toast.makeText(context, R.string.download_ignored, Toast.LENGTH_SHORT).show()
        }
    }

    private fun needsLegacyStoragePermission(): Boolean =
        Build.VERSION.SDK_INT < Build.VERSION_CODES.Q

    private fun hasLegacyStoragePermission(): Boolean =
        ContextCompat.checkSelfPermission(
            context,
            Manifest.permission.WRITE_EXTERNAL_STORAGE,
        ) == PackageManager.PERMISSION_GRANTED

    companion object {
        fun isSupportedHttpUrl(url: String): Boolean {
            val lower = url.trim().lowercase()
            return lower.startsWith("http://") || lower.startsWith("https://")
        }

        fun shouldAttachCookies(downloadUrl: String, activeBaseUrl: String?): Boolean {
            if (!isSupportedHttpUrl(downloadUrl) || activeBaseUrl.isNullOrBlank()) return false
            return ServerStore.isSameOrigin(downloadUrl, activeBaseUrl)
        }
    }
}
