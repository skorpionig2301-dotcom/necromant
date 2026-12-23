package ru.necromant.print

import android.app.PendingIntent
import android.content.BroadcastReceiver
import android.content.Context
import android.content.Intent
import android.content.IntentFilter
import android.hardware.usb.UsbConstants
import android.hardware.usb.UsbDevice
import android.hardware.usb.UsbDeviceConnection
import android.hardware.usb.UsbEndpoint
import android.hardware.usb.UsbInterface
import android.hardware.usb.UsbManager
import android.os.Build
import java.util.concurrent.CountDownLatch
import java.util.concurrent.TimeUnit

object UsbPrint {

    class Session(
        val device: UsbDevice,
        val connection: UsbDeviceConnection,
        private val iface: UsbInterface,
        private val out: UsbEndpoint,
        private val back: UsbEndpoint?,
    ) {
        fun write(data: ByteArray): Int = connection.bulkTransfer(out, data, data.size, 20000)

        fun read(timeoutMs: Int): ByteArray {
            val ep = back ?: return ByteArray(0)
            val buffer = ByteArray(512)
            val read = connection.bulkTransfer(ep, buffer, buffer.size, timeoutMs)
            return if (read > 0) buffer.copyOf(read) else ByteArray(0)
        }

        fun close() {
            try {
                connection.releaseInterface(iface)
            } catch (_: Exception) {
            }
            connection.close()
        }
    }

    fun attached(context: Context): UsbDevice? {
        val manager = context.getSystemService(Context.USB_SERVICE) as UsbManager
        return manager.deviceList.values.firstOrNull { isPrinter(it) }
    }

    fun hasPermission(context: Context, device: UsbDevice): Boolean {
        val manager = context.getSystemService(Context.USB_SERVICE) as UsbManager
        return manager.hasPermission(device)
    }

    fun describe(context: Context, device: UsbDevice): String {
        val name = device.productName?.takeIf { it.isNotBlank() } ?: context.getString(R.string.usb_printer)
        val vendor = device.manufacturerName?.takeIf { it.isNotBlank() }
        return if (vendor != null) "$name · $vendor" else name
    }

    private fun isPrinter(device: UsbDevice): Boolean =
        (0 until device.interfaceCount).any {
            device.getInterface(it).interfaceClass == UsbConstants.USB_CLASS_PRINTER
        }

    fun open(context: Context, device: UsbDevice): Pair<Session?, String> {
        val manager = context.getSystemService(Context.USB_SERVICE) as UsbManager
        var target = device
        var granted = manager.hasPermission(target)
        var round = 0
        while (!granted && round < 2) {
            round++
            if (!askPermission(context, manager, target)) {
                target = manager.deviceList.values
                    .firstOrNull { it.deviceId == device.deviceId } ?: target
                granted = manager.hasPermission(target)
                continue
            }
            target = manager.deviceList.values
                .firstOrNull { it.deviceId == device.deviceId } ?: target
            granted = manager.hasPermission(target)
        }
        if (!granted) {
            return null to context.getString(R.string.usb_denied)
        }
        val connection = manager.openDevice(target)
            ?: return null to context.getString(R.string.usb_busy)
        val printerIfaces = (0 until target.interfaceCount)
            .map { target.getInterface(it) }
            .filter { it.interfaceClass == UsbConstants.USB_CLASS_PRINTER }
        val iface = printerIfaces.firstOrNull { it.interfaceProtocol == 2 }
            ?: printerIfaces.firstOrNull()
            ?: target.getInterface(0)
        if (!connection.claimInterface(iface, true)) {
            connection.close()
            return null to context.getString(R.string.usb_iface)
        }
        var out: UsbEndpoint? = null
        var back: UsbEndpoint? = null
        for (index in 0 until iface.endpointCount) {
            val ep = iface.getEndpoint(index)
            if (ep.direction == UsbConstants.USB_DIR_OUT && ep.type == UsbConstants.USB_ENDPOINT_XFER_BULK) {
                out = ep
            } else if (ep.direction == UsbConstants.USB_DIR_IN &&
                ep.type == UsbConstants.USB_ENDPOINT_XFER_BULK
            ) {
                back = ep
            }
        }
        val write = out
        if (write == null) {
            connection.releaseInterface(iface)
            connection.close()
            return null to context.getString(R.string.usb_no_channel)
        }
        return Session(target, connection, iface, write, back) to ""
    }

    private fun askPermission(context: Context, manager: UsbManager, device: UsbDevice): Boolean {
        val latch = CountDownLatch(1)
        var granted = false
        val receiver = object : BroadcastReceiver() {
            override fun onReceive(ctx: Context?, intent: Intent?) {
                if (intent?.action == ACTION) {
                    granted = intent.getBooleanExtra(UsbManager.EXTRA_PERMISSION_GRANTED, false)
                    latch.countDown()
                }
            }
        }
        val flags = if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU) {
            Context.RECEIVER_NOT_EXPORTED
        } else {
            0
        }
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU) {
            context.registerReceiver(receiver, IntentFilter(ACTION), flags)
        } else {
            context.registerReceiver(receiver, IntentFilter(ACTION))
        }
        try {
            val intent = PendingIntent.getBroadcast(
                context,
                0,
                Intent(ACTION).setPackage(context.packageName),
                PendingIntent.FLAG_UPDATE_CURRENT or PendingIntent.FLAG_IMMUTABLE,
            )
            manager.requestPermission(device, intent)
            latch.await(60, TimeUnit.SECONDS)
        } finally {
            try {
                context.unregisterReceiver(receiver)
            } catch (_: Exception) {
            }
        }
        return granted
    }

    private const val ACTION = "ru.necromant.print.USB_PERMISSION"
}
