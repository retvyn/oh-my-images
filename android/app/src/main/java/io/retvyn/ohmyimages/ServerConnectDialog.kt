package io.retvyn.ohmyimages

import android.app.Activity
import android.content.DialogInterface
import android.view.LayoutInflater
import android.view.View
import android.view.WindowManager
import android.widget.LinearLayout
import android.widget.ProgressBar
import android.widget.TextView
import androidx.appcompat.app.AlertDialog
import androidx.core.content.ContextCompat
import com.google.android.material.button.MaterialButton
import com.google.android.material.card.MaterialCardView
import com.google.android.material.dialog.MaterialAlertDialogBuilder
import com.google.android.material.textfield.TextInputEditText
import com.google.android.material.textfield.TextInputLayout
import java.util.concurrent.ExecutorService
import java.util.concurrent.Executors
import java.util.concurrent.atomic.AtomicBoolean

class ServerConnectDialog(
    private val activity: Activity,
    private val serverStore: ServerStore,
    private val serverProbe: ServerProbe = ServerProbe(),
    private val allowCancel: Boolean,
    private val onConnected: (ServerProfile) -> Unit,
    private val onDismissed: () -> Unit = {},
) {
    private val executor: ExecutorService = Executors.newSingleThreadExecutor()
    private val dismissed = AtomicBoolean(false)
    private var dialog: AlertDialog? = null

    fun show() {
        val view = LayoutInflater.from(activity).inflate(R.layout.dialog_server_connect, null)
        val inputLayoutUrl = view.findViewById<TextInputLayout>(R.id.inputLayoutUrl)
        val editUrl = view.findViewById<TextInputEditText>(R.id.editServerUrl)
        val editLabel = view.findViewById<TextInputEditText>(R.id.editServerLabel)
        val probeRow = view.findViewById<LinearLayout>(R.id.probeStatusRow)
        val probeProgress = view.findViewById<ProgressBar>(R.id.probeProgress)
        val probeStatusText = view.findViewById<TextView>(R.id.probeStatusText)
        val btnTest = view.findViewById<MaterialButton>(R.id.btnTestConnection)
        val btnConnect = view.findViewById<MaterialButton>(R.id.btnConnect)
        val savedEmpty = view.findViewById<TextView>(R.id.savedServersEmpty)
        val savedContainer = view.findViewById<LinearLayout>(R.id.savedServersContainer)

        val activeProfile = serverStore.getActiveProfile()
        if (activeProfile != null) {
            editUrl.setText(activeProfile.baseUrl)
            editLabel.setText(activeProfile.label)
        }

        fun setBusy(busy: Boolean) {
            btnTest.isEnabled = !busy
            btnConnect.isEnabled = !busy
            editUrl.isEnabled = !busy
            editLabel.isEnabled = !busy
            probeRow.visibility = View.VISIBLE
            probeProgress.visibility = if (busy) View.VISIBLE else View.GONE
            if (busy) {
                probeStatusText.setTextColor(
                    ContextCompat.getColor(activity, android.R.color.tab_indicator_text),
                )
                probeStatusText.text = activity.getString(R.string.server_probe_testing)
            }
        }

        fun showProbeFeedback(result: ServerProbeResult) {
            probeRow.visibility = View.VISIBLE
            probeProgress.visibility = View.GONE
            if (result.reachable) {
                val colorRes = if (result.healthy) R.color.omi_success else R.color.omi_primary
                probeStatusText.setTextColor(ContextCompat.getColor(activity, colorRes))
                val version = result.version ?: "?"
                probeStatusText.text = when {
                    !result.healthy -> activity.getString(
                        R.string.server_probe_degraded,
                        result.errorMessage ?: "degraded",
                    )
                    result.installed == false -> activity.getString(
                        R.string.server_probe_uninstalled,
                        version,
                    )
                    else -> activity.getString(
                        R.string.server_probe_ok,
                        result.siteTitle ?: ServerStore.defaultLabelForUrl(result.baseUrl),
                        version,
                    )
                }
                if (editLabel.text.isNullOrBlank() && !result.siteTitle.isNullOrBlank()) {
                    editLabel.setText(result.siteTitle)
                }
            } else {
                probeStatusText.setTextColor(ContextCompat.getColor(activity, R.color.omi_error))
                probeStatusText.text = activity.getString(
                    R.string.server_probe_failed,
                    result.errorMessage ?: "Unknown error",
                )
            }
        }

        fun runProbe(connectOnSuccess: Boolean, rawUrlOverride: String? = null, labelOverride: String? = null) {
            val rawUrl = (rawUrlOverride ?: editUrl.text?.toString()).orEmpty()
            val normalizedRes = ServerStore.normalizeAndValidateUrl(rawUrl)
            if (normalizedRes.isFailure) {
                inputLayoutUrl.error = activity.getString(R.string.server_invalid_url)
                return
            }
            inputLayoutUrl.error = null
            setBusy(true)

            executor.execute {
                val result = serverProbe.probe(normalizedRes.getOrThrow())
                activity.runOnUiThread {
                    if (dismissed.get() || activity.isFinishing || activity.isDestroyed) return@runOnUiThread
                    setBusy(false)
                    showProbeFeedback(result)
                    if (connectOnSuccess && result.reachable) {
                        val chosenLabel = labelOverride
                            ?: editLabel.text?.toString()?.trim()?.takeIf { it.isNotEmpty() }
                            ?: result.siteTitle
                        val saved = serverStore.saveAndActivate(result.baseUrl, chosenLabel)
                        if (saved.isSuccess) {
                            dismissQuietly()
                            onConnected(saved.getOrThrow())
                        }
                    }
                }
            }
        }

        fun renderSavedProfiles() {
            savedContainer.removeAllViews()
            val profiles = serverStore.listProfiles()
            val currentActiveId = serverStore.getActiveProfile()?.id
            savedEmpty.visibility = if (profiles.isEmpty()) View.VISIBLE else View.GONE

            val inflater = LayoutInflater.from(activity)
            profiles.forEach { profile ->
                val itemView = inflater.inflate(R.layout.item_server_profile, savedContainer, false)
                val card = itemView.findViewById<MaterialCardView>(R.id.profileCard)
                val labelView = itemView.findViewById<TextView>(R.id.profileLabel)
                val activeBadge = itemView.findViewById<TextView>(R.id.profileActiveBadge)
                val urlView = itemView.findViewById<TextView>(R.id.profileUrl)
                val btnDelete = itemView.findViewById<MaterialButton>(R.id.btnDeleteProfile)

                labelView.text = profile.label
                urlView.text = profile.baseUrl
                activeBadge.visibility = if (profile.id == currentActiveId) View.VISIBLE else View.GONE

                card.setOnClickListener {
                    editUrl.setText(profile.baseUrl)
                    editLabel.setText(profile.label)
                    runProbe(connectOnSuccess = true, rawUrlOverride = profile.baseUrl, labelOverride = profile.label)
                }

                btnDelete.setOnClickListener {
                    serverStore.deleteProfile(profile.id)
                    renderSavedProfiles()
                }
                savedContainer.addView(itemView)
            }
        }

        renderSavedProfiles()

        btnTest.setOnClickListener {
            runProbe(connectOnSuccess = false)
        }

        btnConnect.setOnClickListener {
            runProbe(connectOnSuccess = true)
        }

        val builder = MaterialAlertDialogBuilder(activity)
            .setTitle(R.string.server_connect_title)
            .setView(view)
            .setCancelable(allowCancel)

        if (allowCancel) {
            builder.setNegativeButton(R.string.server_cancel) { d, _ ->
                d.dismiss()
            }
        }

        val created = builder.create()
        created.setOnDismissListener { _: DialogInterface ->
            dismissed.set(true)
            executor.shutdownNow()
            onDismissed()
        }
        dialog = created
        created.show()

        // Clamp dialog width cleanly on tablets while allowing full mobile width
        created.window?.let { win ->
            val dm = activity.resources.displayMetrics
            val maxPx = (540 * dm.density).toInt()
            val desiredPx = (dm.widthPixels - (32 * dm.density).toInt()).coerceAtMost(maxPx)
            win.setLayout(desiredPx, WindowManager.LayoutParams.WRAP_CONTENT)
            @Suppress("DEPRECATION")
            win.setSoftInputMode(WindowManager.LayoutParams.SOFT_INPUT_ADJUST_RESIZE)
        }
    }

    private fun dismissQuietly() {
        dismissed.set(true)
        dialog?.dismiss()
        dialog = null
    }
}
