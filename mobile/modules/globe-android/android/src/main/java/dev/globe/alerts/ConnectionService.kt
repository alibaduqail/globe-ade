package dev.globe.alerts

import android.app.Notification
import android.app.NotificationChannel
import android.app.NotificationManager
import android.app.PendingIntent
import android.app.Service
import android.content.Context
import android.content.Intent
import android.os.Build

internal const val REQUESTS = "globe.requests"
internal const val REPLIES = "globe.replies"
private const val CONNECTION = "globe.connection"

internal fun Context.channels(): NotificationManager {
  val manager = getSystemService(NotificationManager::class.java)
  if (Build.VERSION.SDK_INT >= 26) {
    manager.createNotificationChannels(listOf(
      NotificationChannel(CONNECTION, "Connection to computer", NotificationManager.IMPORTANCE_LOW),
      NotificationChannel(REQUESTS, "Approvals and questions", NotificationManager.IMPORTANCE_HIGH),
      NotificationChannel(REPLIES, "Finished replies", NotificationManager.IMPORTANCE_DEFAULT)
    ))
  }
  return manager
}

@Suppress("DEPRECATION")
internal fun Context.notification(channel: String): Notification.Builder {
  val builder = if (Build.VERSION.SDK_INT >= 26) Notification.Builder(this, channel)
                else Notification.Builder(this)
  return builder.setSmallIcon(R.drawable.globe_alert)
    .setVisibility(Notification.VISIBILITY_PRIVATE)
    .setContentTitle("Globe")
    .setOnlyAlertOnce(true)
}

/** Keeps the paired WebSocket and its JS listener alive while the user is away. */
class ConnectionService : Service() {
  override fun onBind(intent: Intent?) = null

  override fun onStartCommand(intent: Intent?, flags: Int, startId: Int): Int {
    channels()
    val launch = packageManager.getLaunchIntentForPackage(packageName)
    val open = PendingIntent.getActivity(this, 0, launch, PendingIntent.FLAG_IMMUTABLE)
    val note = notification(CONNECTION)
      .setContentText("Watching your computer for thread updates")
      .setContentIntent(open)
      .setOngoing(true)
      .build()
    startForeground(1, note)
    return START_NOT_STICKY
  }
}
