package io.retvyn.ohmyimages

import android.Manifest
import android.annotation.SuppressLint
import android.content.Intent
import android.os.Bundle
import android.view.View
import android.webkit.CookieManager
import android.webkit.WebSettings
import android.webkit.WebView
import android.widget.ScrollView
import android.widget.TextView
import android.widget.Toast
import androidx.activity.OnBackPressedCallback
import androidx.activity.result.contract.ActivityResultContracts
import androidx.appcompat.app.AppCompatActivity
import androidx.core.view.ViewCompat
import androidx.core.view.WindowCompat
import androidx.core.view.WindowInsetsCompat
import androidx.swiperefreshlayout.widget.SwipeRefreshLayout
import com.google.android.material.button.MaterialButton
import com.google.android.material.progressindicator.LinearProgressIndicator

class MainActivity : AppCompatActivity() {

    private lateinit var rootContainer: View
    private lateinit var swipeRefresh: SwipeRefreshLayout
    private lateinit var webView: WebView
    private lateinit var progressBar: LinearProgressIndicator
    private lateinit var welcomeOverlay: ScrollView
    private lateinit var errorOverlay: ScrollView
    private lateinit var errorUrlText: TextView
    private lateinit var errorMessageText: TextView

    private lateinit var serverStore: ServerStore
    private lateinit var webViewClient: OmiWebViewClient
    private lateinit var webChromeClient: OmiWebChromeClient
    private lateinit var downloadHelper: DownloadHelper
    private lateinit var androidBridge: AndroidBridge

    private var activeProfile: ServerProfile? = null
    private var pendingDownload: DownloadHelper.PendingDownload? = null
    private var isOverlayOpen: Boolean = false
    private var lastBackPressAt: Long = 0L
    private var isServerDialogOpen: Boolean = false

    private val fileChooserLauncher = registerForActivityResult(
        ActivityResultContracts.StartActivityForResult(),
    ) { result ->
        webChromeClient.handleActivityResult(result.resultCode, result.data)
    }

    private val storagePermissionLauncher = registerForActivityResult(
        ActivityResultContracts.RequestPermission(),
    ) { granted ->
        val pending = pendingDownload
        pendingDownload = null
        if (granted && pending != null) {
            downloadHelper.enqueue(pending)
        } else if (!granted) {
            Toast.makeText(this, R.string.download_permission_needed, Toast.LENGTH_SHORT).show()
        }
    }

    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        WindowCompat.setDecorFitsSystemWindows(window, false)
        setContentView(R.layout.activity_main)

        bindViews()
        applyEdgeToEdgeInsets()

        serverStore = ServerStore(this)
        setupWebView()
        setupBackHandling()

        val savedProfile = serverStore.getActiveProfile()
        if (savedProfile == null) {
            showWelcomeState()
            openServerDialog(allowCancel = false)
        } else {
            activeProfile = savedProfile
            val restored = savedInstanceState != null && webView.restoreState(savedInstanceState) != null
            if (restored) {
                webViewClient.currentMainFrameUrl = webView.url ?: savedProfile.baseUrl
            } else {
                loadServer(savedProfile)
            }
        }
    }

    private fun bindViews() {
        rootContainer = findViewById(R.id.rootContainer)
        swipeRefresh = findViewById(R.id.swipeRefresh)
        webView = findViewById(R.id.webView)
        progressBar = findViewById(R.id.progressBar)
        welcomeOverlay = findViewById(R.id.welcomeOverlay)
        errorOverlay = findViewById(R.id.errorOverlay)
        errorUrlText = findViewById(R.id.errorUrl)
        errorMessageText = findViewById(R.id.errorMessage)

        findViewById<MaterialButton>(R.id.btnWelcomeConnect).setOnClickListener {
            openServerDialog(allowCancel = activeProfile != null)
        }
        findViewById<MaterialButton>(R.id.btnRetry).setOnClickListener {
            retryOrLoadActiveServer()
        }
        findViewById<MaterialButton>(R.id.btnReload).setOnClickListener {
            reloadActiveServerRoot()
        }
        findViewById<MaterialButton>(R.id.btnSwitchServer).setOnClickListener {
            openServerDialog(allowCancel = activeProfile != null)
        }
    }

    private fun applyEdgeToEdgeInsets() {
        ViewCompat.setOnApplyWindowInsetsListener(rootContainer) { view, windowInsets ->
            val insets = windowInsets.getInsets(
                WindowInsetsCompat.Type.systemBars() or
                    WindowInsetsCompat.Type.displayCutout() or
                    WindowInsetsCompat.Type.ime(),
            )
            view.setPadding(insets.left, insets.top, insets.right, insets.bottom)
            windowInsets
        }
    }

    @SuppressLint("SetJavaScriptEnabled")
    private fun setupWebView() {
        val cookieManager = CookieManager.getInstance()
        cookieManager.setAcceptCookie(true)
        cookieManager.setAcceptThirdPartyCookies(webView, true)

        webView.settings.apply {
            javaScriptEnabled = true
            domStorageEnabled = true
            allowFileAccess = false
            allowContentAccess = true
            mixedContentMode = WebSettings.MIXED_CONTENT_COMPATIBILITY_MODE
            useWideViewPort = true
            loadWithOverviewMode = true
            setSupportZoom(true)
            builtInZoomControls = true
            displayZoomControls = false
            setSupportMultipleWindows(false)
            javaScriptCanOpenWindowsAutomatically = true
            mediaPlaybackRequiresUserGesture = false

            val defaultUa = userAgentString.orEmpty()
                .replace("; wv", "")
                .replace(";wv", "")
                .trim()
            val suffix = "OhMyImagesAndroid/${BuildConfig.VERSION_NAME}"
            userAgentString = if (defaultUa.contains(suffix)) defaultUa else "$defaultUa $suffix".trim()
        }

        downloadHelper = DownloadHelper(
            context = this,
            activeBaseUrlProvider = { activeProfile?.baseUrl },
        ) { pending ->
            pendingDownload = pending
            storagePermissionLauncher.launch(Manifest.permission.WRITE_EXTERNAL_STORAGE)
        }
        webView.setDownloadListener(downloadHelper)

        webViewClient = OmiWebViewClient(
            context = this,
            activeBaseUrlProvider = { activeProfile?.baseUrl },
            onPageLoadingChanged = { loading ->
                if (!loading) {
                    swipeRefresh.isRefreshing = false
                }
            },
            onMainFrameError = { failedUrl, message ->
                showErrorOverlay(failedUrl, message)
            },
            onMainFrameLoaded = { _ ->
                hideErrorOverlay()
                welcomeOverlay.visibility = View.GONE
            },
            onRenderProcessCrashed = {
                reloadActiveServerRoot()
            },
        )
        webView.webViewClient = webViewClient

        webChromeClient = OmiWebChromeClient(
            activity = this,
            fileChooserLauncher = fileChooserLauncher,
            onProgressChangedCallback = { progress ->
                if (progress in 1..99) {
                    progressBar.visibility = View.VISIBLE
                    progressBar.setProgressCompat(progress, true)
                } else {
                    progressBar.visibility = View.GONE
                }
            },
        )
        webView.webChromeClient = webChromeClient

        androidBridge = AndroidBridge(
            context = this,
            activeBaseUrlProvider = { activeProfile?.baseUrl },
            currentMainFrameUrlProvider = { webViewClient.currentMainFrameUrl },
            onOpenServerSettings = {
                openServerDialog(allowCancel = activeProfile != null)
            },
            onSetOverlayOpen = { open ->
                isOverlayOpen = open
                swipeRefresh.isEnabled = !open
                if (open && swipeRefresh.isRefreshing) {
                    swipeRefresh.isRefreshing = false
                }
            },
        )
        webView.addJavascriptInterface(androidBridge, "__OMI_ANDROID__")

        swipeRefresh.setOnChildScrollUpCallback { _, _ ->
            isOverlayOpen || webView.scrollY > 0
        }
        swipeRefresh.setOnRefreshListener {
            if (activeProfile != null && errorOverlay.visibility == View.VISIBLE) {
                retryOrLoadActiveServer()
            } else if (webView.url != null) {
                webView.reload()
            } else {
                swipeRefresh.isRefreshing = false
            }
        }
    }

    private fun setupBackHandling() {
        onBackPressedDispatcher.addCallback(
            this,
            object : OnBackPressedCallback(true) {
                override fun handleOnBackPressed() {
                    if (errorOverlay.visibility == View.VISIBLE && webView.canGoBack()) {
                        hideErrorOverlay()
                        webView.goBack()
                        return
                    }
                    if (webView.canGoBack()) {
                        webView.goBack()
                        return
                    }
                    val now = System.currentTimeMillis()
                    if (now - lastBackPressAt < 2_000L) {
                        finish()
                    } else {
                        lastBackPressAt = now
                        Toast.makeText(
                            this@MainActivity,
                            R.string.back_press_exit_hint,
                            Toast.LENGTH_SHORT,
                        ).show()
                    }
                }
            },
        )
    }

    private fun openServerDialog(allowCancel: Boolean) {
        if (isServerDialogOpen) return
        isServerDialogOpen = true
        ServerConnectDialog(
            activity = this,
            serverStore = serverStore,
            allowCancel = allowCancel,
            onConnected = { profile ->
                activeProfile = profile
                webViewClient.resetSessionState()
                loadServer(profile)
            },
            onDismissed = {
                isServerDialogOpen = false
                if (activeProfile == null) {
                    showWelcomeState()
                }
            },
        ).show()
    }

    private fun loadServer(profile: ServerProfile) {
        activeProfile = profile
        welcomeOverlay.visibility = View.GONE
        hideErrorOverlay()
        isOverlayOpen = false
        swipeRefresh.isEnabled = true
        webViewClient.resetSessionState()
        webViewClient.currentMainFrameUrl = profile.baseUrl
        webView.clearHistory()
        webView.loadUrl(profile.baseUrl)
    }

    private fun retryOrLoadActiveServer() {
        val profile = activeProfile
        if (profile == null) {
            openServerDialog(allowCancel = false)
            return
        }
        hideErrorOverlay()
        if (!webView.url.isNullOrBlank() && webView.url != "about:blank") {
            webView.reload()
        } else {
            webView.loadUrl(profile.baseUrl)
        }
    }

    private fun reloadActiveServerRoot() {
        val profile = activeProfile
        if (profile == null) {
            openServerDialog(allowCancel = false)
            return
        }
        hideErrorOverlay()
        webViewClient.resetSessionState()
        webViewClient.currentMainFrameUrl = profile.baseUrl
        webView.loadUrl(profile.baseUrl)
    }

    private fun showWelcomeState() {
        welcomeOverlay.visibility = View.VISIBLE
        errorOverlay.visibility = View.GONE
        progressBar.visibility = View.GONE
    }

    private fun showErrorOverlay(failedUrl: String, message: String) {
        swipeRefresh.isRefreshing = false
        progressBar.visibility = View.GONE
        errorUrlText.text = failedUrl.ifBlank { activeProfile?.baseUrl.orEmpty() }
        errorMessageText.text = message
        errorOverlay.visibility = View.VISIBLE
    }

    private fun hideErrorOverlay() {
        errorOverlay.visibility = View.GONE
    }

    override fun onSaveInstanceState(outState: Bundle) {
        super.onSaveInstanceState(outState)
        webView.saveState(outState)
    }

    override fun onNewIntent(intent: Intent) {
        super.onNewIntent(intent)
        setIntent(intent)
    }

    override fun onPause() {
        super.onPause()
        CookieManager.getInstance().flush()
        webView.onPause()
    }

    override fun onResume() {
        super.onResume()
        webView.onResume()
    }

    override fun onStop() {
        super.onStop()
        CookieManager.getInstance().flush()
    }

    override fun onDestroy() {
        webChromeClient.clearPendingFileChooser()
        webView.removeJavascriptInterface("__OMI_ANDROID__")
        webView.destroy()
        super.onDestroy()
    }
}
