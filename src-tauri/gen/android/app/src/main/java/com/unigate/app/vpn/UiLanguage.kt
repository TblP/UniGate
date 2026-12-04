package com.unigate.app.vpn

import android.content.Context
import android.content.res.Configuration
import androidx.annotation.StringRes
import java.util.Locale

/** Language selected in UniGate settings, including surfaces outside the WebView. */
object UiLanguage {
    private const val PREFS = "unigate_ui_language"
    private const val KEY = "language"

    /** Кэш локализованного контекста: createConfigurationContext создаёт новый
     *  AssetManager (дорого, видно по логам «locale list changing»). Раньше он
     *  вызывался на КАЖДЫЙ text() — до ~7 раз за переключение плитки/виджета,
     *  что блокировало main-thread и давало лаг шторки. Создаём один раз на язык. */
    private class Localized(val language: String, val context: Context)

    @Volatile private var cached: Localized? = null

    fun set(context: Context, value: String) {
        val language = if (value == "en") "en" else "ru"
        context.getSharedPreferences(PREFS, Context.MODE_PRIVATE).edit()
            .putString(KEY, language).apply()
        cached = null
    }

    fun text(context: Context, @StringRes id: Int, vararg args: Any): String {
        val language = context.getSharedPreferences(PREFS, Context.MODE_PRIVATE)
            .getString(KEY, "ru") ?: "ru"
        return localizedContext(context, language).getString(id, *args)
    }

    private fun localizedContext(context: Context, language: String): Context {
        cached?.let { if (it.language == language) return it.context }
        return synchronized(this) {
            cached?.let { if (it.language == language) return it.context }
            val app = context.applicationContext
            val config = Configuration(app.resources.configuration)
            config.setLocale(Locale.forLanguageTag(language))
            val created = Localized(language, app.createConfigurationContext(config))
            cached = created
            created.context
        }
    }
}
