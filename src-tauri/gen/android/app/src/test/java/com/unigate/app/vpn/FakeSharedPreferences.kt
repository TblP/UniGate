package com.unigate.app.vpn

import android.content.SharedPreferences
import java.util.concurrent.ConcurrentHashMap

/**
 * In-memory [SharedPreferences] stand-in for JVM unit tests.
 *
 * Android's unit-test stubs throw on every real method call, and the quick-control
 * record is plain preference data, so the store is exercised against this fake.
 * It mirrors the two behaviours the store relies on: `putX(key, null)` removes the
 * key, and `putStringSet` replaces (never merges with) the previous set.
 */
internal class FakeSharedPreferences(
    initial: Map<String, Any?> = emptyMap(),
) : SharedPreferences {
    private val values = ConcurrentHashMap<String, Any?>(initial)

    /** Number of `edit()` sessions, i.e. how many write transactions were opened. */
    var editSessions = 0
        private set

    /** Number of synchronous `commit()` calls. */
    var commits = 0
        private set

    /** Number of asynchronous `apply()` calls. */
    var applies = 0
        private set

    var failCommit = false
    var failApply = false

    fun raw(key: String): Any? = values[key]

    fun hasRaw(key: String): Boolean = values.containsKey(key)

    override fun getAll(): MutableMap<String, *> = HashMap(values)

    override fun getString(key: String, defValue: String?): String? =
        values[key] as? String ?: defValue

    @Suppress("UNCHECKED_CAST")
    override fun getStringSet(key: String, defValues: MutableSet<String>?): MutableSet<String>? =
        (values[key] as? Set<String>)?.toMutableSet() ?: defValues

    override fun getInt(key: String, defValue: Int): Int = values[key] as? Int ?: defValue

    override fun getLong(key: String, defValue: Long): Long = values[key] as? Long ?: defValue

    override fun getFloat(key: String, defValue: Float): Float = values[key] as? Float ?: defValue

    override fun getBoolean(key: String, defValue: Boolean): Boolean =
        values[key] as? Boolean ?: defValue

    override fun contains(key: String): Boolean = values.containsKey(key)

    override fun edit(): SharedPreferences.Editor {
        editSessions += 1
        return Editor()
    }

    override fun registerOnSharedPreferenceChangeListener(
        listener: SharedPreferences.OnSharedPreferenceChangeListener?,
    ) = Unit

    override fun unregisterOnSharedPreferenceChangeListener(
        listener: SharedPreferences.OnSharedPreferenceChangeListener?,
    ) = Unit

    private inner class Editor : SharedPreferences.Editor {
        private val staged = HashMap<String, Any?>()
        private val removed = HashSet<String>()
        private var clearRequested = false

        private fun stage(key: String, value: Any?) {
            if (value == null) {
                staged.remove(key)
                removed.add(key)
            } else {
                removed.remove(key)
                staged[key] = value
            }
        }

        override fun putString(key: String, value: String?): SharedPreferences.Editor {
            stage(key, value)
            return this
        }

        override fun putStringSet(
            key: String,
            values: MutableSet<String>?,
        ): SharedPreferences.Editor {
            stage(key, values?.toSet())
            return this
        }

        override fun putInt(key: String, value: Int): SharedPreferences.Editor {
            stage(key, value)
            return this
        }

        override fun putLong(key: String, value: Long): SharedPreferences.Editor {
            stage(key, value)
            return this
        }

        override fun putFloat(key: String, value: Float): SharedPreferences.Editor {
            stage(key, value)
            return this
        }

        override fun putBoolean(key: String, value: Boolean): SharedPreferences.Editor {
            stage(key, value)
            return this
        }

        override fun remove(key: String): SharedPreferences.Editor {
            stage(key, null)
            return this
        }

        override fun clear(): SharedPreferences.Editor {
            clearRequested = true
            return this
        }

        override fun commit(): Boolean {
            commits += 1
            if (failCommit) return false
            applyToParent()
            return true
        }

        override fun apply() {
            applies += 1
            if (failApply) return
            applyToParent()
        }

        private fun applyToParent() {
            if (clearRequested) values.clear()
            removed.forEach { values.remove(it) }
            values.putAll(staged)
        }
    }
}
