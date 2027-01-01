package com.wirelink.app

import android.app.Notification
import android.app.NotificationChannel
import android.app.NotificationManager
import android.app.PendingIntent
import android.app.Service
import android.content.Context
import android.content.Intent
import android.content.pm.ServiceInfo
import android.net.wifi.WifiManager
import android.os.Handler
import android.os.IBinder
import android.os.Looper
import android.os.PowerManager
import android.os.Process
import androidx.core.app.NotificationCompat
import androidx.core.app.ServiceCompat
import java.util.concurrent.atomic.AtomicInteger

/** Keeps WireLink running, awake and on the network until the user presses Stop. */
class ReceiveService : Service() {
  companion object {
    private const val ON = 1
    private const val STOP = "com.wirelink.app.STOP"
    private val nextAlert = AtomicInteger(100)
    @Volatile private var running: ReceiveService? = null

    private var last = "" to -1

    fun again() = show(last.first, last.second)

    fun show(text: String, percent: Int) {
      last = text to percent
      val s = running ?: return
      s.getSystemService(NotificationManager::class.java).notify(ON, s.lasting(text, percent))
    }

    fun alert(ctx: Context, title: String, body: String, urgent: Boolean) {
      if (MainActivity.inFront) return
      channels(ctx)
      val n = NotificationCompat.Builder(ctx, if (urgent) "ask" else "done")
        .setSmallIcon(R.drawable.ic_notify)
        .setContentTitle(title)
        .setContentText(body)
        .setStyle(NotificationCompat.BigTextStyle().bigText(body))
        .setContentIntent(open(ctx))
        .setAutoCancel(true)
        .setPriority(if (urgent) NotificationCompat.PRIORITY_HIGH else NotificationCompat.PRIORITY_DEFAULT)
        .build()
      ctx.getSystemService(NotificationManager::class.java).notify(nextAlert.incrementAndGet(), n)
    }

    private fun open(ctx: Context): PendingIntent =
      PendingIntent.getActivity(
        ctx, 0,
        Intent(ctx, MainActivity::class.java).setAction(Intent.ACTION_MAIN).addCategory(Intent.CATEGORY_LAUNCHER),
        PendingIntent.FLAG_IMMUTABLE or PendingIntent.FLAG_UPDATE_CURRENT,
      )

    private fun channels(ctx: Context) {
      ctx.getSystemService(NotificationManager::class.java).createNotificationChannels(
        listOf(
          NotificationChannel("on", "Ready to receive", NotificationManager.IMPORTANCE_LOW).apply { setShowBadge(false) },
          NotificationChannel("done", "Transfers", NotificationManager.IMPORTANCE_DEFAULT),
          NotificationChannel("ask", "Questions", NotificationManager.IMPORTANCE_HIGH),
        )
      )
    }
  }

  private var wake: PowerManager.WakeLock? = null
  private var wifi: WifiManager.WifiLock? = null
  private var announcements: WifiManager.MulticastLock? = null

  override fun onBind(intent: Intent?): IBinder? = null

  override fun onStartCommand(intent: Intent?, flags: Int, startId: Int): Int {
    if (intent?.action == STOP) {
      // The engine saves its state and then ends the app. If it hangs, this does.
      Phone.stopping = true
      Handler(Looper.getMainLooper()).postDelayed({ stopSelf(); Process.killProcess(Process.myPid()) }, 5000)
      return START_NOT_STICKY
    }
    channels(this)
    if (!Phone.serving) {
      // Android ended the app and started only the service again. Receiving needs the engine, and
      // that starts with the screen.
      alert(this, "WireLink was stopped by Android", "Tap to receive files again.", false)
      stopSelf()
      return START_NOT_STICKY
    }
    ServiceCompat.startForeground(this, ON, lasting(last.first, last.second), ServiceInfo.FOREGROUND_SERVICE_TYPE_CONNECTED_DEVICE)
    running = this
    hold()
    return START_STICKY
  }

  @Suppress("DEPRECATION")
  private fun hold() {
    if (wake != null) return
    wake = getSystemService(PowerManager::class.java).newWakeLock(PowerManager.PARTIAL_WAKE_LOCK, "WireLink:on").apply { acquire() }
    val w = applicationContext.getSystemService(WifiManager::class.java)
    wifi = w.createWifiLock(WifiManager.WIFI_MODE_FULL_HIGH_PERF, "WireLink").apply { acquire() }
    announcements = w.createMulticastLock("WireLink").apply { acquire() }
  }

  override fun onDestroy() {
    running = null
    wake?.release()
    wifi?.release()
    announcements?.release()
    super.onDestroy()
  }

  private fun lasting(text: String, percent: Int): Notification {
    val stop = PendingIntent.getService(
      this, 1, Intent(this, ReceiveService::class.java).setAction(STOP), PendingIntent.FLAG_IMMUTABLE,
    )
    val b = NotificationCompat.Builder(this, "on")
      .setSmallIcon(R.drawable.ic_notify)
      .setContentTitle(text.ifEmpty { "Ready to receive" })
      .setContentText(if (text.isEmpty()) "Paired computers can send files to this device" else if (percent >= 0) "$percent%" else null)
      .setContentIntent(open(this))
      .setOngoing(true)
      .setOnlyAlertOnce(true)
      .setShowWhen(false)
      .setForegroundServiceBehavior(NotificationCompat.FOREGROUND_SERVICE_IMMEDIATE)
      .addAction(0, "Stop", stop)
    if (text.isNotEmpty()) b.setProgress(100, percent.coerceAtLeast(0), percent < 0)
    return b.build()
  }
}
