package ru.necromant.print

import android.app.Activity
import android.content.Context
import android.content.Intent
import android.content.res.Configuration
import android.graphics.ImageDecoder
import android.graphics.drawable.AnimatedImageDrawable
import android.net.Uri
import android.os.Build
import android.os.Bundle
import android.os.Handler
import android.os.Looper
import android.os.SystemClock
import android.print.PrintManager
import android.provider.Settings
import android.util.TypedValue
import android.widget.Button
import android.widget.ImageView
import android.widget.RadioGroup
import android.widget.TextView
import android.widget.Toast

/**
 * The first screen: whether printing is ready, two ways to choose what to print
 * and the quality of the next sheet. Everything that is set once lives in the
 * settings screen.
 */
class MainActivity : Activity() {
    private val openFile = 42
    private val openPhoto = 43
    /** Ten quick pokes on the printer light the skull; a slow one does not. */
    private var heroTaps = 0
    private var heroTapAt = 0L
    private var skullShown = false
    private val readyHandler = Handler(Looper.getMainLooper())
    private var readyToken = 0
    private var lastStatus = -1
    private val readyPoll = object : Runnable {
        override fun run() {
            checkReadiness()
            readyHandler.postDelayed(this, 15_000)
        }
    }

    override fun attachBaseContext(newBase: android.content.Context) {
        super.attachBaseContext(Lang.wrap(newBase))
    }

    override fun onCreate(savedInstanceState: Bundle?) {
        applyTheme()
        super.onCreate(savedInstanceState)
        setContentView(R.layout.activity_main)

        findViewById<ImageView>(R.id.wordmark).setImageResource(
            if (darkTheme()) R.drawable.wordmark_dark else R.drawable.wordmark_light,
        )

        // «by ermiyaev» is a link: the signature stays quiet on the home page,
        // and the contacts open in a dialog instead of being buried in the guide.
        findViewById<TextView>(R.id.authorLine).apply {
            paintFlags = paintFlags or android.graphics.Paint.UNDERLINE_TEXT_FLAG
            setOnClickListener { showAuthor() }
        }

        val serviceBanner = findViewById<android.view.View>(R.id.serviceBanner)
        serviceBanner.visibility = if (printServiceEnabled()) android.view.View.GONE else android.view.View.VISIBLE

        findViewById<android.view.View>(R.id.statusCard).setOnClickListener {
            startActivity(Intent(this, SettingsActivity::class.java))
        }
        findViewById<TextView>(R.id.appVersion).text = getString(
            R.string.version_label,
            packageManager.getPackageInfo(packageName, 0).versionName,
        )
        findViewById<android.view.View>(R.id.queueCard).setOnClickListener {
            startActivity(Intent(this, QueueActivity::class.java))
        }
        // The home page has to fit without scrolling on any phone: the hero and
        // the three tiles take a share of the screen instead of fixed dp.
        val screenHeight = resources.displayMetrics.heightPixels
        val density = resources.displayMetrics.density
        fun share(fraction: Float, min: Int, max: Int): Int =
            (screenHeight * fraction).toInt().coerceIn((min * density).toInt(), (max * density).toInt())
        findViewById<ImageView>(R.id.hero).let {
            it.layoutParams = it.layoutParams.apply { height = share(0.19f, 96, 168) }
        }
        // The scanner is a slim row, not a tile: giving it the tile height left
        // a large empty card on the home page.
        listOf(R.id.pickFile, R.id.pickPhoto).forEach { id ->
            val tile = findViewById<android.view.View>(id)
            tile.layoutParams = tile.layoutParams.apply { height = share(0.155f, 96, 140) }
        }
        applyStatus(4)

        findViewById<Button>(R.id.enableService).setOnClickListener {
            startActivity(Intent(Settings.ACTION_PRINT_SETTINGS))
        }

        findViewById<TextView>(R.id.openSettings).setOnClickListener {
            startActivity(Intent(this, SettingsActivity::class.java))
        }

        findViewById<TextView>(R.id.openHelp).setOnClickListener {
            startActivity(Intent(this, HelpActivity::class.java))
        }

        findViewById<android.view.View>(R.id.pickScan).setOnClickListener {
            startActivity(Intent(this, ScanActivity::class.java))
        }

        tapPrinterForSkull()
        val quality = findViewById<RadioGroup>(R.id.qualityGroup)
        when (Prefs.quality(this)) {
            "draft" -> quality.check(R.id.qualityDraft)
            "text" -> quality.check(R.id.qualityText)
            else -> quality.check(R.id.qualityPhoto)
        }
        quality.setOnCheckedChangeListener { _, id ->
            Prefs.setQuality(
                this,
                when (id) {
                    R.id.qualityDraft -> "draft"
                    R.id.qualityText -> "text"
                    else -> "photo"
                },
            )
        }

        findViewById<android.view.View>(R.id.pickFile).setOnClickListener {
            val intent = Intent(Intent.ACTION_OPEN_DOCUMENT).apply {
                addCategory(Intent.CATEGORY_OPENABLE)
                type = "*/*"
                putExtra(Intent.EXTRA_ALLOW_MULTIPLE, true)
                putExtra(
                    Intent.EXTRA_MIME_TYPES,
                    arrayOf(
                        "application/pdf",
                        "image/*",
                        "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
                        "application/msword",
                        "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet",
                        "application/vnd.ms-excel",
                        "application/vnd.oasis.opendocument.spreadsheet",
                        "application/rtf",
                        "text/rtf",
                        "text/csv",
                        "text/tab-separated-values",
                        "text/plain",
                        "text/markdown",
                        "text/html",
                    ),
                )
            }
            startActivityForResult(intent, openFile)
        }

        // Two ways in, because people think "document" and "picture" separately:
        // one opens the file manager, the other the gallery.
        findViewById<android.view.View>(R.id.pickPhoto).setOnClickListener {
            val intent = Intent(Intent.ACTION_OPEN_DOCUMENT).apply {
                addCategory(Intent.CATEGORY_OPENABLE)
                type = "image/*"
                putExtra(Intent.EXTRA_ALLOW_MULTIPLE, true)
            }
            startActivityForResult(intent, openPhoto)
        }

        showLast()
        handleShared(intent)
    }

    override fun onNewIntent(intent: Intent) {
        super.onNewIntent(intent)
        handleShared(intent)
    }

    /** Only true when our service is among the ones the system has enabled. */
    private fun printServiceEnabled(): Boolean {
        // The Class overload of getSystemService only exists from Android 6:
        // on 5.0 it threw NoSuchMethodError at start-up. The string form works
        // on every version.
        val manager = getSystemService(Context.PRINT_SERVICE) as? PrintManager ?: return false
        val id = android.content.ComponentName(this, NecromantPrintService::class.java)
        // isPrintServiceEnabled is Android 7 and newer. Before that the system
        // keeps the enabled services in a secure setting; the banner that asks
        // to switch the service on is the only thing that depends on this, so a
        // simple string test is enough.
        return if (android.os.Build.VERSION.SDK_INT >= 33) {
            manager.isPrintServiceEnabled(id)
        } else {
            val enabled = android.provider.Settings.Secure.getString(
                contentResolver,
                "enabled_print_services",
            ) ?: return false
            enabled.contains("ru.necromant.print/.NecromantPrintService")
        }
    }

    @Deprecated("Deprecated in Java")
    override fun onActivityResult(requestCode: Int, resultCode: Int, data: Intent?) {
        super.onActivityResult(requestCode, resultCode, data)
        if (resultCode != RESULT_OK) return
        if (requestCode != openFile && requestCode != openPhoto) return
        val picked = mutableListOf<Uri>()
        val clip = data?.clipData
        if (clip != null) {
            for (index in 0 until clip.itemCount) {
                picked.add(clip.getItemAt(index).uri)
            }
        }
        data?.data?.let { if (picked.isEmpty()) picked.add(it) }
        openPrint(picked)
    }

    /**
     * «Поделиться → Necromant»: one picture or a whole selection. The print
     * screen opens first, so the pages can be set up before they are sent.
     */
    private fun handleShared(intent: Intent?) {
        when (intent?.action) {
            Intent.ACTION_VIEW -> {
                val uri = intent.data ?: return
                openPrint(listOf(uri))
            }
            Intent.ACTION_SEND -> {
                val uri = intent.getParcelableExtra<Uri>(Intent.EXTRA_STREAM) ?: return
                openPrint(listOf(uri))
            }
            Intent.ACTION_SEND_MULTIPLE -> {
                val list = intent.getParcelableArrayListExtra<Uri>(Intent.EXTRA_STREAM) ?: return
                openPrint(list)
            }
        }
    }

    private fun openPrint(uris: List<Uri>) {
        if (uris.isEmpty()) return
        val screen = Intent(this, PrintActivity::class.java).apply {
            putParcelableArrayListExtra("uris", ArrayList(uris))
            data = uris.first()
            putExtra("mime", contentResolver.getType(uris.first()) ?: "")
        }
        startActivity(screen)
    }

    /** Who made the program, and how to reach him: the signature is the way in. */
    private fun showAuthor() {
        val mail = "eugene.ermiyaev@gmail.com"
        val links = arrayOf(
            "Telegram: @stmatrixx",
            "GitHub: github.com/ermiyaev/necromant",
            getString(R.string.author_mail_item, mail),
        )
        // The addresses in the message are links too: a person copies them far
        // more often than he taps a list row under the text.
        val message = android.text.SpannableString(getString(R.string.author_message, mail))
        fun link(text: String, url: String) {
            val at = message.indexOf(text)
            if (at >= 0) {
                message.setSpan(
                    android.text.style.URLSpan(url),
                    at,
                    at + text.length,
                    android.text.Spanned.SPAN_EXCLUSIVE_EXCLUSIVE,
                )
            }
        }
        link("Telegram: @stmatrixx", "https://t.me/stmatrixx")
        link("github.com/ermiyaev/necromant", "https://github.com/ermiyaev/necromant")
        link(mail, "mailto:$mail")

        val dialog = android.app.AlertDialog.Builder(this)
            .setTitle(getString(R.string.app_name))
            .setMessage(message)
            .setItems(links) { _, which ->
                if (which == 2) {
                    startActivity(
                        Intent(Intent.ACTION_SENDTO, android.net.Uri.parse("mailto:$mail")),
                    )
                } else {
                    val url = if (which == 0) {
                        "https://t.me/stmatrixx"
                    } else {
                        "https://github.com/ermiyaev/necromant"
                    }
                    startActivity(Intent(Intent.ACTION_VIEW, android.net.Uri.parse(url)))
                }
            }
            .setNegativeButton(R.string.author_close, null)
            .create()
        dialog.show()
        (dialog.findViewById<TextView>(android.R.id.message))?.movementMethod =
            android.text.method.LinkMovementMethod.getInstance()
    }

    /**
     * Ten quick pokes on the printer light the skull and it burns on its own.
     * A pause longer than half a second starts the count again, so an ordinary
     * poke at the picture never sets it off by accident.
     */
    /**
     * Five quick taps light the skull; five more put the printer back, so the
     * joke is reversible and nobody is stuck with it.
     */
    private fun tapPrinterForSkull() {
        val hero = findViewById<ImageView>(R.id.hero)
        hero.setOnClickListener {
            val now = SystemClock.elapsedRealtime()
            if (now - heroTapAt > 650) heroTaps = 0
            heroTapAt = now
            heroTaps++
            if (heroTaps < 5) return@setOnClickListener
            heroTaps = 0
            skullShown = !skullShown
            if (!skullShown) {
                hero.setImageResource(R.drawable.printer)
                return@setOnClickListener
            }
            if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.P) {
                try {
                    val source = ImageDecoder.createSource(resources, R.raw.skull)
                    val drawable = ImageDecoder.decodeDrawable(source)
                    hero.setImageDrawable(drawable)
                    (drawable as? AnimatedImageDrawable)?.start()
                    return@setOnClickListener
                } catch (e: Exception) {
                    // Fall through to the still first frame.
                }
            }
            hero.setImageResource(R.raw.skull)
        }
    }

    override fun onResume() {
        super.onResume()
        val banner = findViewById<android.view.View>(R.id.serviceBanner)
        banner.visibility = if (printServiceEnabled()) android.view.View.GONE else android.view.View.VISIBLE
        readyHandler.removeCallbacks(readyPoll)
        readyPoll.run()
        showLast()
        val count = QueueStore.items(this).size
        findViewById<TextView>(R.id.queueHint).text =
            if (count == 0) getString(R.string.queue_empty)
            else "$count · ${QueuePrinter.source(this)}"
    }

    override fun onPause() {
        readyHandler.removeCallbacks(readyPoll)
        super.onPause()
    }

    /**
     * A database of installed services is not proof that a printer is there.
     * Ask the configured computer or router, and only then call it ready.
     */
    private fun checkReadiness() {
        // The cable is the fastest route and needs no network at all: if a
        // printer is plugged into the phone, that is the truth to show, not
        // "принтер не отвечает" about a router it never asked.
        val cable = UsbPrint.attached(this)
        if (cable != null && UsbPrint.hasPermission(this, cable)) {
            lastStatus = 0
            applyStatus(0)
            findViewById<TextView>(R.id.statusText).setText(R.string.status_cable)
            findViewById<TextView>(R.id.statusHint).text =
                "${UsbPrint.describe(this, cable)} · ${getString(R.string.pages_per_minute)}"
            return
        }
        if (Prefs.mode(this) == "usb") {
            lastStatus = 1
            applyStatus(1)
            findViewById<TextView>(R.id.statusText).setText(R.string.status_cable_none)
            findViewById<TextView>(R.id.statusHint).text =
                getString(R.string.insert_otg)
            return
        }
        if (!printServiceEnabled()) {
            lastStatus = 3
            applyStatus(3)
            return
        }
        // A slow probe must not flash «Проверяю» every fifteen seconds; it is
        // shown only until the first answer.
        if (lastStatus < 0) applyStatus(4)
        val token = ++readyToken
        val direct = Prefs.mode(this) == "direct"
        val host = if (direct) Prefs.routerHost(this) else Prefs.host(this)
        val port = Prefs.port(this)
        Thread {
            val state = when {
                host.isBlank() -> 2
                direct -> if (RouterCheck.run(host) == RouterCheck.Result.READY) 0 else 1
                else -> if (Ipp.identity(host, port)) 0 else 1
            }
            runOnUiThread {
                if (token == readyToken && !isFinishing) {
                    lastStatus = state
                    applyStatus(state)
                }
            }
        }.start()
    }

    /** 0 ready, 1 waiting, 2 no address, 3 service off, 4 checking. */
    private fun applyStatus(state: Int) {
        if (isFinishing) return
        val text = findViewById<TextView>(R.id.statusText)
        val hint = findViewById<TextView>(R.id.statusHint)
        val icon = findViewById<ImageView>(R.id.statusIcon)
        val accent = attrColor(R.attr.accent)
        val muted = attrColor(R.attr.muted)
        text.setTextColor(if (state == 0) accent else muted)
        when (state) {
            0 -> {
                text.setText(R.string.status_ready)
                hint.setText(R.string.status_hint_ready)
                icon.setImageResource(R.drawable.ic_check)
                icon.setColorFilter(accent)
            }
            1 -> {
                text.setText(R.string.status_waiting)
                hint.setText(R.string.status_hint_waiting)
                icon.setImageResource(R.drawable.ic_printer)
                icon.setColorFilter(muted)
            }
            2 -> {
                text.setText(R.string.status_no_address)
                hint.setText(R.string.status_hint_no_address)
                icon.setImageResource(R.drawable.ic_settings)
                icon.setColorFilter(muted)
            }
            3 -> {
                text.setText(R.string.status_service_off)
                hint.setText(R.string.status_hint_service_off)
                icon.setImageResource(R.drawable.ic_settings)
                icon.setColorFilter(muted)
            }
            else -> {
                text.setText(R.string.status_checking)
                hint.setText(R.string.status_hint_checking)
                icon.setImageResource(R.drawable.ic_printer)
                icon.setColorFilter(muted)
            }
        }
    }

    private fun attrColor(id: Int): Int {
        val value = TypedValue()
        theme.resolveAttribute(id, value, true)
        return value.data
    }

    /** The «last print» card stays out of the way until something was printed. */
    private fun showLast() {
        val text = Prefs.lastResult(this)
        findViewById<TextView>(R.id.lastResult).text = text
        findViewById<android.view.View>(R.id.lastCard).visibility =
            if (text.isBlank()) android.view.View.GONE else android.view.View.VISIBLE
    }

    private fun applyTheme() {
        setTheme(if (darkTheme()) R.style.AppTheme_Dark else R.style.AppTheme)
    }

    private fun darkTheme(): Boolean = when (Prefs.theme(this)) {
        1 -> true
        2 -> false
        else -> (resources.configuration.uiMode and Configuration.UI_MODE_NIGHT_MASK) ==
            Configuration.UI_MODE_NIGHT_YES
    }

    private fun toast(text: String) {
        Toast.makeText(this, text, Toast.LENGTH_SHORT).show()
    }
}
