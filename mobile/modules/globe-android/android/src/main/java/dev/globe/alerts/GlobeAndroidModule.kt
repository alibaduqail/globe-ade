package dev.globe.alerts

import android.app.NotificationManager
import android.app.PendingIntent
import android.content.Context
import android.content.Intent
import android.net.Uri
import android.os.Build
import android.os.Handler
import android.os.Looper
import expo.modules.kotlin.modules.Module
import expo.modules.kotlin.modules.ModuleDefinition
import java.util.UUID
import java.util.concurrent.ConcurrentHashMap

class GlobeAndroidModule : Module() {
  private val context get() = requireNotNull(appContext.reactContext).applicationContext
  private val handler = Handler(Looper.getMainLooper())
  private val timers = ConcurrentHashMap<Int, Runnable>()

  // The launcher is exported. Accept a thread target only from our immutable PendingIntent.
  private fun token(): String {
    val prefs = context.getSharedPreferences("globe.alerts", Context.MODE_PRIVATE)
    return prefs.getString("token", null) ?: UUID.randomUUID().toString().also {
      prefs.edit().putString("token", it).apply()
    }
  }

  private fun receive(intent: Intent?): Map<String, String>? {
    intent ?: return null
    if (intent.flags and Intent.FLAG_ACTIVITY_LAUNCHED_FROM_HISTORY != 0) return null
    val input = when {
      intent.action == Intent.ACTION_SEND && intent.type == "text/plain" -> {
        val text = intent.getCharSequenceExtra(Intent.EXTRA_TEXT)?.toString() ?: return null
        if (text.isBlank()) return null
        mapOf("text" to text)
      }
      intent.action == "dev.globe.OPEN_THREAD" && intent.getStringExtra("token") == token() -> {
        mapOf("thread" to (intent.data?.lastPathSegment ?: return null))
      }
      else -> return null
    }
    intent.action = Intent.ACTION_MAIN
    intent.data = null
    intent.removeExtra(Intent.EXTRA_TEXT)
    intent.removeExtra("token")
    return input
  }

  override fun definition() = ModuleDefinition {
    Name("GlobeAndroid")
    Events("incoming", "timer")
    OnNewIntent { intent -> receive(intent)?.let { sendEvent("incoming", it) } }
    Function("initial") { receive(appContext.currentActivity?.intent) }

    // React Native pauses JS timers on Android when the activity stops.
    Function("schedule") { id: Int, delay: Double ->
      val task = Runnable {
        if (timers.remove(id) != null) sendEvent("timer", mapOf("id" to id))
      }
      timers[id] = task
      handler.postDelayed(task, delay.toLong())
    }
    Function("cancel") { id: Int ->
      timers.remove(id)?.let { handler.removeCallbacks(it) }
    }

    Function("allowed") { context.channels().areNotificationsEnabled() }
    Function("watch") { enabled: Boolean ->
      val service = Intent(context, ConnectionService::class.java)
      if (enabled) {
        context.channels()
        if (Build.VERSION.SDK_INT >= 26) context.startForegroundService(service)
        else context.startService(service)
      } else {
        context.stopService(service)
      }
      Unit
    }

    Function("clear") {
      context.getSystemService(NotificationManager::class.java).cancelAll()
      context.getSharedPreferences("globe.alerts", Context.MODE_PRIVATE).edit().clear().apply()
    }
    // Android can keep a posted request across a process restart.
    Function("posted") {
      context.getSystemService(NotificationManager::class.java).activeNotifications
        .filter { it.id == 2 && it.tag != null }
        .map { mapOf("thread" to it.tag, "answer" to it.notification.extras.getBoolean("answer")) }
    }
    Function("dismiss") { thread: String ->
      context.getSystemService(NotificationManager::class.java).cancel(thread, 2)
    }
    Function("notifyThread") { thread: String, needsAnswer: Boolean ->
      val channel = if (needsAnswer) REQUESTS else REPLIES
      val launch = requireNotNull(context.packageManager.getLaunchIntentForPackage(context.packageName))
        .setAction("dev.globe.OPEN_THREAD")
        .setData(Uri.Builder().scheme("globe").authority("thread").appendPath(thread).build())
        .putExtra("token", token())
        .addFlags(Intent.FLAG_ACTIVITY_SINGLE_TOP or Intent.FLAG_ACTIVITY_CLEAR_TOP)
      val tap = PendingIntent.getActivity(context, 0, launch,
        PendingIntent.FLAG_UPDATE_CURRENT or PendingIntent.FLAG_IMMUTABLE)
      val note = context.notification(channel)
        .setContentText(if (needsAnswer) "A thread needs your approval or answer." else "A reply is ready.")
        .setAutoCancel(true)
        .setContentIntent(tap)
        .build()
      note.extras.putBoolean("answer", needsAnswer)
      context.channels().notify(thread, 2, note)
    }

    OnDestroy {
      handler.removeCallbacksAndMessages(null)
      timers.clear()
      appContext.reactContext?.let { it.stopService(Intent(it, ConnectionService::class.java)) }
    }
  }
}
