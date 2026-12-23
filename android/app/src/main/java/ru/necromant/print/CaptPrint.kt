package ru.necromant.print

import android.content.Context
import android.graphics.Bitmap
import android.graphics.Color
import android.graphics.Matrix
import android.graphics.pdf.PdfRenderer
import android.os.ParcelFileDescriptor
import android.os.PowerManager
import java.io.File

/**
 * Direct printing: a PDF page is drawn at 600 dpi into the LBP-810 printable
 * window and handed to the CAPT core, which sends it to the router's print
 * server. No computer in between.
 *
 * The page is rendered in bands: a full A4 sheet at 600 dpi is 128 MB as an
 * ARGB bitmap, which no phone should allocate, while one band is a few MB.
 */
object CaptPrint {
    /**
     * Print contrast is a gamma curve, not a scale around mid grey: white has
     * to stay white while a pale pencil line gets darker. 70 lightens, 140
     * darkens; the printer's threshold then decides what survives.
     */
    fun gammaOf(contrast: Int): Double = contrast.coerceIn(40, 400) / 100.0

    fun gammaByte(grey: Int, contrast: Int): Int {
        val v = grey.coerceIn(0, 255) / 255.0
        return (255.0 * Math.pow(v, gammaOf(contrast))).toInt().coerceIn(0, 255)
    }

    private val LUT_100 = (40..400 step 10).associateWith { level ->
        IntArray(256) { gammaByte(it, level) }
    }

    /** Printable window of the LBP-810 at 600 dpi, in dots. */
    private const val W = 4864
    private const val H = 7016
    private const val BAND = 256

    /**
     * Print the chosen pages of `pdf`. An empty answer means the sheets went
     * out; anything else is the reason they did not.
     */
    fun printPdf(
        context: Context,
        pdf: ByteArray,
        host: String,
        pages: List<IntRange>?,
        quality: String,
        contrast: Int = 100,
        usb: UsbPrint.Session? = null,
        onPage: (Int, Int) -> Unit,
    ): String {
        if (pdf.isEmpty()) return context.getString(R.string.cp_empty)
        // Exchange journal: without it a failed job says nothing about where it
        // broke, and the phone has no console to ask.
        val journal = java.io.File(
            context.getExternalFilesDir(null) ?: context.filesDir,
            "print.log",
        )
        journal.delete()
        Core.nativeSetLog(journal.absolutePath)
        // A page takes a while on this printer; a dimmed screen keeps the
        // activity alive and the person informed instead of letting Android
        // freeze the job halfway.
        val power = context.getSystemService(Context.POWER_SERVICE) as PowerManager
        val lock = power.newWakeLock(
            PowerManager.SCREEN_DIM_WAKE_LOCK or PowerManager.ON_AFTER_RELEASE,
            "necromant:print",
        )
        lock.acquire(10 * 60 * 1000L)
        val file = File.createTempFile("necro-print", ".pdf", context.cacheDir)
        return try {
            file.writeBytes(pdf)
            ParcelFileDescriptor.open(file, ParcelFileDescriptor.MODE_READ_ONLY).use { pfd ->
                PdfRenderer(pfd).use { renderer ->
                    val chosen = choosePages(renderer.pageCount, pages)
                    if (chosen.isEmpty()) return context.getString(R.string.cp_no_pages)
                    // Half the printer window: 300 dpi, the same raster the
                    // desktop capsule sends. The full window would be four
                    // times the bytes, and the print server resets the
                    // connection when a page does not fit its small buffer.
                    val pw = W / 2
                    val ph = H / 2
                    val gray = ByteArray(pw * ph)
                    // Over the cable the document is one job, as the official
                    // driver does it, so the engine keeps running between
                    // sheets. Through the router every sheet is its own job:
                    // the print server drops the link otherwise.
                    val started =
                        if (usb != null) Core.nativePrintStartUsb(usb)
                        else Core.nativePrintStart(host, 9100)
                    if (started.isNotEmpty()) return started
                    try {
                        for ((step, index) in chosen.withIndex()) {
                            onPage(step + 1, chosen.size)
                            val page = renderer.openPage(index)
                            try {
                                renderWindow(page, gray, pw, ph, contrast)
                            } finally {
                                page.close()
                            }
                            val last = (usb != null && step == chosen.size - 1) || usb == null
                            val answer =
                                if (usb != null) {
                                    Core.nativePrintPage("usb", 0, gray, pw, ph, quality, last)
                                } else {
                                    Core.nativePrintPage(host, 9100, gray, pw, ph, quality, last)
                                }
                            if (answer.isNotEmpty()) return answer
                        }
                    } finally {
                        if (usb != null) Core.nativePrintEndUsb()
                        else Core.nativePrintEnd(host, 9100)
                    }
                }
            }
            ""
        } catch (e: Exception) {
            e.message ?: context.getString(R.string.cp_prepare_failed)
        } finally {
            if (lock.isHeld) lock.release()
            file.delete()
        }
    }

    /** 1-based ranges from the print screen, or every page. */
    private fun choosePages(count: Int, pages: List<IntRange>?): List<Int> {
        if (pages.isNullOrEmpty()) return (0 until count).toList()
        val out = mutableListOf<Int>()
        for (range in pages) {
            for (number in range) {
                val index = number - 1
                if (index in 0 until count && !out.contains(index)) out.add(index)
            }
        }
        return out
    }

    /** Grey pixels of the page, drawn at 300 dpi into `w` by `h` rows. */
    private fun renderWindow(
        page: PdfRenderer.Page,
        out: ByteArray,
        w: Int,
        h: Int,
        contrast: Int = 100,
    ) {
        val landscape = page.width > page.height
        val pageW = (if (landscape) page.height else page.width).toFloat()
        val pageH = (if (landscape) page.width else page.height).toFloat()
        val base = 300f / 72f
        val fit = minOf(w / (pageW * base), h / (pageH * base))
        val scale = base * fit
        // Centring the page in the target gives exactly the driver's margins
        // for A4 (112 dots left, 120 top) once the native side scales it to the
        // printer's 600 dpi window.
        val padX = (w - pageW * scale) / 2f
        val padY = (h - pageH * scale) / 2f

        val root = Matrix()
        if (landscape) {
            // The printer only feeds portrait: a landscape page is turned the
            // same way the desktop capsule turns it.
            root.setRotate(90f)
            root.postTranslate(page.height.toFloat(), 0f)
        }
        root.postScale(scale, scale)
        root.postTranslate(padX, padY)

        val bitmap = Bitmap.createBitmap(w, BAND, Bitmap.Config.ARGB_8888)
        val pixels = IntArray(w * BAND)
        try {
            var top = 0
            while (top < h) {
                val rows = minOf(BAND, h - top)
                bitmap.eraseColor(Color.WHITE)
                val band = Matrix(root)
                band.postTranslate(0f, -top.toFloat())
                page.render(bitmap, null, band, PdfRenderer.Page.RENDER_MODE_FOR_DISPLAY)
                bitmap.getPixels(pixels, 0, w, 0, 0, w, rows)
                var at = top * w
                var p = 0
                for (row in 0 until rows) {
                    for (x in 0 until w) {
                        val c = pixels[p++]
                        var grey = (((c shr 16) and 0xff) * 77 +
                            ((c shr 8) and 0xff) * 151 +
                            (c and 0xff) * 28) shr 8
                        // The printer is strictly black or white, so a pale
                        // pencil line can fall under its threshold and vanish.
                        // The same contrast the preview shows is applied here,
                        // around mid grey, before the dither sees the page.
                        if (contrast != 100) {
                            grey = LUT_100[contrast]?.get(grey) ?: gammaByte(grey, contrast)
                        }
                        out[at++] = grey.toByte()
                    }
                }
                top += rows
            }
        } finally {
            bitmap.recycle()
        }
    }
}
