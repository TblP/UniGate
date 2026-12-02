package com.unigate.app.vpn

import android.content.Context
import android.content.SharedPreferences

/**
 * Everything quick controls, the tile, widgets and sticky/Always-on restore replay.
 *
 * The value is immutable on purpose: one start attempt captures it once, so a newer
 * attempt cannot change what an older attempt records.
 */
internal data class VpnConnectionSnapshot(
    val config: String,
    val awgConfig: String?,
    val xrayConfig: String?,
    val profileName: String,
    val includePackages: List<String>,
    val excludePackages: List<String>,
    /**
     * `null` means "not known": the connection was saved before this metadata existed.
     * It must stay distinguishable from an explicit `false`, otherwise a legacy profile
     * would silently switch the RU bypass off on the next quick start.
     */
    val ruBypassRequested: Boolean?,
)

/** Persistence boundary for the last connection that actually started. */
internal interface VpnConnectionStore {
    /** The stored record, or `null` when nothing usable is saved. */
    fun read(): VpnConnectionSnapshot?

    /**
     * Writes the whole snapshot as one atomic preferences transaction, so a reader can
     * never observe a config paired with another profile's options. Returns `false`
     * when the transaction did not land.
     */
    fun write(snapshot: VpnConnectionSnapshot): Boolean
}

/**
 * Android implementation of [VpnConnectionStore].
 *
 * All option keys are written in a single [SharedPreferences.Editor] and committed
 * synchronously: the caller records the connection only after the tunnel came up and
 * must know whether the record landed. A `null` optional value removes its key instead
 * of storing a blank one.
 */
internal class SharedPreferencesVpnConnectionStore(
    private val prefs: SharedPreferences,
) : VpnConnectionStore {
    constructor(context: Context) : this(
        context.getSharedPreferences(PREFS, Context.MODE_PRIVATE),
    )

    override fun read(): VpnConnectionSnapshot? {
        val config = prefs.getString(KEY_CONFIG, null)?.takeIf { it.isNotBlank() } ?: return null
        return VpnConnectionSnapshot(
            config = config,
            awgConfig = prefs.getString(KEY_AWG_CONFIG, null)?.takeIf { it.isNotBlank() },
            xrayConfig = prefs.getString(KEY_XRAY_CONFIG, null)?.takeIf { it.isNotBlank() },
            profileName = prefs.getString(KEY_PROFILE_NAME, null).orEmpty().ifBlank { DEFAULT_PROFILE },
            includePackages = prefs.getStringSet(KEY_INCLUDE_PACKAGES, emptySet()).orEmpty().toList(),
            excludePackages = prefs.getStringSet(KEY_EXCLUDE_PACKAGES, emptySet()).orEmpty().toList(),
            ruBypassRequested = if (prefs.contains(KEY_RU_BYPASS)) {
                prefs.getBoolean(KEY_RU_BYPASS, false)
            } else {
                null
            },
        )
    }

    override fun write(snapshot: VpnConnectionSnapshot): Boolean {
        val editor = prefs.edit()
            .putString(KEY_CONFIG, snapshot.config)
            .putString(KEY_AWG_CONFIG, snapshot.awgConfig)
            .putString(KEY_XRAY_CONFIG, snapshot.xrayConfig)
            .putString(KEY_PROFILE_NAME, snapshot.profileName)
            .putStringSet(KEY_INCLUDE_PACKAGES, snapshot.includePackages.toSet())
            .putStringSet(KEY_EXCLUDE_PACKAGES, snapshot.excludePackages.toSet())
        // Unknown metadata is left untouched: neither removed (a legacy record would
        // keep its meaning) nor coerced to `false`.
        snapshot.ruBypassRequested?.let { editor.putBoolean(KEY_RU_BYPASS, it) }
        return editor.commit()
    }

    companion object {
        /** Preferences file shared with the quick-control state and sticky flag. */
        const val PREFS = "unigate_quick_control"
        const val DEFAULT_PROFILE = "UniGate"

        private const val KEY_CONFIG = "config"
        private const val KEY_AWG_CONFIG = "awg_config"
        private const val KEY_XRAY_CONFIG = "xrayConfig"
        private const val KEY_PROFILE_NAME = "profile_name"
        private const val KEY_INCLUDE_PACKAGES = "include_packages"
        private const val KEY_EXCLUDE_PACKAGES = "exclude_packages"
        private const val KEY_RU_BYPASS = "ru_bypass_requested"
    }
}
