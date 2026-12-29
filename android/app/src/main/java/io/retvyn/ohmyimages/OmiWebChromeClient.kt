package io.retvyn.ohmyimages

import android.app.Activity
import android.content.ClipData
import android.content.Intent
import android.net.Uri
import android.provider.MediaStore
import android.view.ViewGroup
import android.webkit.JsPromptResult
import android.webkit.JsResult
import android.webkit.MimeTypeMap
import android.webkit.ValueCallback
import android.webkit.WebChromeClient
import android.webkit.WebView
import android.widget.EditText
import android.widget.FrameLayout
import androidx.activity.result.ActivityResultLauncher
import androidx.core.content.FileProvider
import com.google.android.material.dialog.MaterialAlertDialogBuilder
import java.io.File
import java.util.Locale
import java.util.concurrent.atomic.AtomicBoolean

class OmiWebChromeClient(
    private val activity: Activity,
    private val fileChooserLauncher: ActivityResultLauncher<Intent>,
    private val onProgressChangedCallback: (Int) -> Unit,
) : WebChromeClient() {

    private var pendingCallback: ValueCallback<Array<Uri>>? = null
    private var pendingCameraUri: Uri? = null
    private var pendingCameraFile: File? = null

    override fun onProgressChanged(view: WebView?, newProgress: Int) {
        super.onProgressChanged(view, newProgress)
        onProgressChangedCallback(newProgress)
    }

    override fun onShowFileChooser(
        webView: WebView?,
        filePathCallback: ValueCallback<Array<Uri>>?,
        fileChooserParams: FileChooserParams?,
    ): Boolean {
        if (filePathCallback == null) return false
        clearPendingFileChooser()
        pendingCallback = filePathCallback

        val acceptTypes = fileChooserParams?.acceptTypes
            ?.map { it.trim() }
            ?.filter { it.isNotEmpty() }
            .orEmpty()
        val allowMultiple = fileChooserParams?.mode == FileChooserParams.MODE_OPEN_MULTIPLE
        val captureEnabled = fileChooserParams?.isCaptureEnabled == true

        if (captureEnabled) {
            val cameraIntent = createCameraIntent()
            if (cameraIntent != null) {
                try {
                    fileChooserLauncher.launch(cameraIntent)
                    return true
                } catch (_: Exception) {
                    clearPendingCameraArtifacts()
                }
            }
        }

        val mimeInfo = resolveMimeSpec(acceptTypes)
        val contentIntent = Intent(Intent.ACTION_GET_CONTENT).apply {
            addCategory(Intent.CATEGORY_OPENABLE)
            type = mimeInfo.primaryType
            if (mimeInfo.extraMimeTypes.isNotEmpty()) {
                putExtra(Intent.EXTRA_MIME_TYPES, mimeInfo.extraMimeTypes.toTypedArray())
            }
            putExtra(Intent.EXTRA_ALLOW_MULTIPLE, allowMultiple)
        }

        val initialIntents = mutableListOf<Intent>()
        if (mimeInfo.allowsImages) {
            createCameraIntent()?.let { initialIntents.add(it) }
        }

        val chooser = Intent.createChooser(
            contentIntent,
            activity.getString(R.string.file_chooser_title),
        ).apply {
            if (initialIntents.isNotEmpty()) {
                putExtra(Intent.EXTRA_INITIAL_INTENTS, initialIntents.toTypedArray())
            }
        }

        return try {
            fileChooserLauncher.launch(chooser)
            true
        } catch (_: Exception) {
            clearPendingFileChooser()
            false
        }
    }

    fun handleActivityResult(resultCode: Int, data: Intent?) {
        val callback = pendingCallback ?: return
        pendingCallback = null

        if (resultCode != Activity.RESULT_OK) {
            clearPendingCameraArtifacts()
            callback.onReceiveValue(null)
            return
        }

        val uris = mutableListOf<Uri>()
        val clip: ClipData? = data?.clipData
        if (clip != null) {
            for (i in 0 until clip.itemCount) {
                clip.getItemAt(i)?.uri?.let { uris.add(it) }
            }
        } else if (data?.data != null) {
            data.data?.let { uris.add(it) }
        }

        val camUri = pendingCameraUri
        val camFile = pendingCameraFile
        if (uris.isEmpty() && camUri != null && camFile != null && camFile.exists() && camFile.length() > 0L) {
            uris.add(camUri)
        } else if (uris.isNotEmpty()) {
            clearPendingCameraArtifacts()
        }

        pendingCameraUri = null
        pendingCameraFile = null
        callback.onReceiveValue(if (uris.isEmpty()) null else uris.toTypedArray())
    }

    fun clearPendingFileChooser() {
        pendingCallback?.onReceiveValue(null)
        pendingCallback = null
        clearPendingCameraArtifacts()
    }

    private fun clearPendingCameraArtifacts() {
        pendingCameraFile?.let { file ->
            if (file.exists()) {
                file.delete()
            }
        }
        pendingCameraFile = null
        pendingCameraUri = null
    }

    private fun createCameraIntent(): Intent? {
        val intent = Intent(MediaStore.ACTION_IMAGE_CAPTURE)
        if (intent.resolveActivity(activity.packageManager) == null) {
            return null
        }
        return try {
            val dir = File(activity.cacheDir, "camera").apply { mkdirs() }
            val photoFile = File.createTempFile("omi_capture_", ".jpg", dir)
            val uri = FileProvider.getUriForFile(
                activity,
                "${activity.packageName}.fileprovider",
                photoFile,
            )
            pendingCameraFile = photoFile
            pendingCameraUri = uri
            intent.apply {
                putExtra(MediaStore.EXTRA_OUTPUT, uri)
                addFlags(Intent.FLAG_GRANT_WRITE_URI_PERMISSION or Intent.FLAG_GRANT_READ_URI_PERMISSION)
            }
        } catch (_: Exception) {
            clearPendingCameraArtifacts()
            null
        }
    }

    override fun onJsAlert(
        view: WebView?,
        url: String?,
        message: String?,
        result: JsResult?,
    ): Boolean {
        if (result == null) return false
        val handled = AtomicBoolean(false)
        MaterialAlertDialogBuilder(activity)
            .setMessage(message.orEmpty())
            .setPositiveButton(R.string.js_dialog_ok) { _, _ ->
                if (!handled.getAndSet(true)) result.confirm()
            }
            .setOnCancelListener {
                if (!handled.getAndSet(true)) result.cancel()
            }
            .setOnDismissListener {
                if (!handled.getAndSet(true)) result.cancel()
            }
            .show()
        return true
    }

    override fun onJsConfirm(
        view: WebView?,
        url: String?,
        message: String?,
        result: JsResult?,
    ): Boolean {
        if (result == null) return false
        val handled = AtomicBoolean(false)
        MaterialAlertDialogBuilder(activity)
            .setMessage(message.orEmpty())
            .setPositiveButton(R.string.js_dialog_ok) { _, _ ->
                if (!handled.getAndSet(true)) result.confirm()
            }
            .setNegativeButton(R.string.js_dialog_cancel) { _, _ ->
                if (!handled.getAndSet(true)) result.cancel()
            }
            .setOnCancelListener {
                if (!handled.getAndSet(true)) result.cancel()
            }
            .setOnDismissListener {
                if (!handled.getAndSet(true)) result.cancel()
            }
            .show()
        return true
    }

    override fun onJsPrompt(
        view: WebView?,
        url: String?,
        message: String?,
        defaultValue: String?,
        result: JsPromptResult?,
    ): Boolean {
        if (result == null) return false
        val handled = AtomicBoolean(false)
        val input = EditText(activity).apply {
            setText(defaultValue.orEmpty())
            setSelection(text?.length ?: 0)
        }
        val padPx = (20 * activity.resources.displayMetrics.density).toInt()
        val container = FrameLayout(activity).apply {
            setPadding(padPx, padPx / 2, padPx, 0)
            addView(
                input,
                FrameLayout.LayoutParams(
                    ViewGroup.LayoutParams.MATCH_PARENT,
                    ViewGroup.LayoutParams.WRAP_CONTENT,
                ),
            )
        }
        MaterialAlertDialogBuilder(activity)
            .setMessage(message.orEmpty())
            .setView(container)
            .setPositiveButton(R.string.js_dialog_ok) { _, _ ->
                if (!handled.getAndSet(true)) result.confirm(input.text?.toString().orEmpty())
            }
            .setNegativeButton(R.string.js_dialog_cancel) { _, _ ->
                if (!handled.getAndSet(true)) result.cancel()
            }
            .setOnCancelListener {
                if (!handled.getAndSet(true)) result.cancel()
            }
            .setOnDismissListener {
                if (!handled.getAndSet(true)) result.cancel()
            }
            .show()
        return true
    }

    private data class MimeSpec(
        val primaryType: String,
        val extraMimeTypes: List<String>,
        val allowsImages: Boolean,
    )

    private fun resolveMimeSpec(acceptTypes: List<String>): MimeSpec {
        if (acceptTypes.isEmpty()) {
            return MimeSpec(primaryType = "*/*", extraMimeTypes = emptyList(), allowsImages = true)
        }
        val mimes = linkedSetOf<String>()
        var hasCustomOrUnknownExtension = false
        var allowsImages = false

        for (raw in acceptTypes) {
            val token = raw.lowercase(Locale.ROOT)
            when {
                token == "*/*" -> {
                    allowsImages = true
                    return MimeSpec(primaryType = "*/*", extraMimeTypes = emptyList(), allowsImages = true)
                }
                token.startsWith("image/") -> {
                    allowsImages = true
                    mimes.add(token)
                }
                token.contains("/") -> {
                    mimes.add(token)
                }
                token.startsWith(".") -> {
                    val ext = token.removePrefix(".")
                    if (ext in IMAGE_EXTENSIONS) {
                        allowsImages = true
                    }
                    val mapped = MimeTypeMap.getSingleton().getMimeTypeFromExtension(ext)
                    if (mapped != null) {
                        mimes.add(mapped)
                    } else {
                        hasCustomOrUnknownExtension = true
                    }
                }
                else -> hasCustomOrUnknownExtension = true
            }
        }

        if (hasCustomOrUnknownExtension || mimes.isEmpty()) {
            return MimeSpec(primaryType = "*/*", extraMimeTypes = emptyList(), allowsImages = allowsImages)
        }
        if (mimes.size == 1) {
            return MimeSpec(primaryType = mimes.first(), extraMimeTypes = emptyList(), allowsImages = allowsImages)
        }
        return MimeSpec(
            primaryType = "*/*",
            extraMimeTypes = mimes.toList(),
            allowsImages = allowsImages,
        )
    }

    companion object {
        private val IMAGE_EXTENSIONS = setOf("jpg", "jpeg", "png", "webp", "gif", "bmp", "avif", "heic", "heif", "svg")
    }
}
