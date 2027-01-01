package com.wirelink.app

import android.Manifest
import android.annotation.SuppressLint
import android.app.NotificationManager
import android.content.Context
import android.content.Intent
import android.content.IntentFilter
import android.content.pm.PackageManager
import android.content.res.Configuration
import android.media.MediaScannerConnection
import android.net.Uri
import android.os.Build
import android.os.Environment
import android.os.Handler
import android.os.Looper
import android.os.PowerManager
import android.os.Process
import android.os.storage.StorageManager
import android.provider.DocumentsContract
import android.provider.OpenableColumns
import android.provider.Settings
import android.webkit.MimeTypeMap
import android.widget.Toast
import androidx.core.content.FileProvider
import androidx.core.content.IntentCompat
import java.io.File
import java.util.UUID
import java.util.concurrent.ConcurrentHashMap
import kotlin.concurrent.thread
import org.json.JSONArray
import org.json.JSONObject

/** Everything the Rust half asks Android to do. Called from any thread, also without a screen. */
object Phone {
  /** Copies never fill the storage further than this. */
  private const val SPARE = 300L * 1024 * 1024
  private val picks = ConcurrentHashMap<String, String>()
  @Volatile private var picking: String? = null
  @Volatile var stopping = false
  /** The engine runs in this process. */
  @Volatile var serving = false

  @JvmStatic
  fun call(ctx: Context, what: String, arg: String): String =
    try {
      when (what) {
        "dir" -> ctx.filesDir.absolutePath
        "name" -> Settings.Global.getString(ctx.contentResolver, "device_name") ?: Build.MODEL
        "status" -> status(ctx)
        "storages" -> storages(ctx)
        "settings" -> settings(ctx, arg)
        "pick" -> pick()
        "picked" -> picks.remove(arg) ?: ""
        "look" -> look(ctx, arg == "dark")
        "view" -> view(ctx, File(arg))
        "folder" -> folder(ctx, File(arg))
        "scan" -> scan(ctx, File(arg))
        "serve" -> serve(ctx)
        "progress" -> JSONObject(arg).let { ReceiveService.show(it.getString("text"), it.optInt("percent", -1)); "" }
        "alert" -> JSONObject(arg).let { ReceiveService.alert(ctx, it.getString("title"), it.getString("body"), it.getBoolean("urgent")); "" }
        "visible" -> if (MainActivity.visible) "yes" else "no"
        "stopping" -> if (stopping) "yes" else "no"
        "end" -> end(ctx)
        else -> "!Unknown request $what"
      }
    } catch (e: Exception) {
      "!" + (e.message ?: e.javaClass.simpleName)
    }

  // ---- permissions and settings ------------------------------------------------------------

  private fun status(ctx: Context): String {
    val usb = ctx.registerReceiver(null, IntentFilter("android.hardware.usb.action.USB_STATE"))
    return JSONObject()
      .put("files", Environment.isExternalStorageManager())
      .put("notifications", ctx.getSystemService(NotificationManager::class.java).areNotificationsEnabled())
      .put("battery", ctx.getSystemService(PowerManager::class.java).isIgnoringBatteryOptimizations(ctx.packageName))
      .put("front", MainActivity.inFront)
      .put("usb", usb?.getBooleanExtra("connected", false) == true)
      .toString()
  }

  @SuppressLint("BatteryLife")
  private fun settings(ctx: Context, what: String): String {
    val app = Uri.parse("package:${ctx.packageName}")
    val tries = when (what) {
      "files" -> listOf(
        Intent(Settings.ACTION_MANAGE_APP_ALL_FILES_ACCESS_PERMISSION, app),
        Intent(Settings.ACTION_MANAGE_ALL_FILES_ACCESS_PERMISSION),
      )
      "notifications" -> {
        if (askForNotifications(ctx)) return ""
        listOf(Intent(Settings.ACTION_APP_NOTIFICATION_SETTINGS).putExtra(Settings.EXTRA_APP_PACKAGE, ctx.packageName))
      }
      "battery" -> listOf(
        Intent(Settings.ACTION_REQUEST_IGNORE_BATTERY_OPTIMIZATIONS, app),
        Intent(Settings.ACTION_IGNORE_BATTERY_OPTIMIZATION_SETTINGS),
      )
      "tethering" -> listOf(Intent("android.settings.TETHER_SETTINGS"), Intent(Settings.ACTION_WIRELESS_SETTINGS))
      else -> return "!Unknown setting $what"
    }
    return if (tries.any { start(ctx, it) }) "" else "!This phone does not have that settings screen."
  }

  /** Android asks at most twice by itself. After that only its settings screen helps. */
  private fun askForNotifications(ctx: Context): Boolean {
    val screen = MainActivity.current ?: return false
    if (Build.VERSION.SDK_INT < 33) return false
    val name = Manifest.permission.POST_NOTIFICATIONS
    if (ctx.checkSelfPermission(name) == PackageManager.PERMISSION_GRANTED) return false
    val prefs = ctx.getSharedPreferences("phone", Context.MODE_PRIVATE)
    if (prefs.getBoolean("asked", false) && !screen.shouldShowRequestPermissionRationale(name)) return false
    prefs.edit().putBoolean("asked", true).apply()
    screen.runOnUiThread { screen.requestPermissions(arrayOf(name), 1) }
    return true
  }

  private fun start(ctx: Context, intent: Intent): Boolean =
    try {
      ctx.startActivity(intent.addFlags(Intent.FLAG_ACTIVITY_NEW_TASK))
      true
    } catch (e: Exception) {
      false
    }

  fun isDark(ctx: Context): Boolean {
    val system = ctx.resources.configuration.uiMode and Configuration.UI_MODE_NIGHT_MASK == Configuration.UI_MODE_NIGHT_YES
    return ctx.getSharedPreferences("phone", Context.MODE_PRIVATE).getBoolean("dark", system)
  }

  private fun look(ctx: Context, dark: Boolean): String {
    ctx.getSharedPreferences("phone", Context.MODE_PRIVATE).edit().putBoolean("dark", dark).apply()
    MainActivity.current?.let { it.runOnUiThread { it.look(dark) } }
    return ""
  }

  private fun storages(ctx: Context): String {
    val list = JSONArray()
    for (v in ctx.getSystemService(StorageManager::class.java).storageVolumes) {
      val dir = v.directory ?: continue
      if (v.state != Environment.MEDIA_MOUNTED) continue
      list.put(JSONArray().put(if (v.isPrimary) "Internal storage" else v.getDescription(ctx)).put(dir.absolutePath))
    }
    return list.toString()
  }

  // ---- choosing files ----------------------------------------------------------------------

  private fun pick(): String {
    val screen = MainActivity.current ?: return "!Open WireLink first."
    val id = UUID.randomUUID().toString()
    picking?.let { picks[it] = "[]" }
    picking = id
    screen.runOnUiThread {
      try {
        screen.pick()
      } catch (e: Exception) {
        chosen(screen.applicationContext, emptyList())
      }
    }
    return id
  }

  fun chosen(ctx: Context, uris: List<Uri>) {
    val id = picking ?: return
    picking = null
    thread { picks[id] = JSONArray(resolveAll(ctx, uris, true)).toString() }
  }

  /**
   * Files from the Share button go to the same place as those from the right-click menu on
   * computers. Any app can call this with anything in it, so nothing in here may throw, and the
   * interface asks before it sends.
   */
  fun shared(ctx: Context, intent: Intent?) {
    try {
      val uris: List<Uri> = when (intent?.action) {
        Intent.ACTION_SEND -> listOfNotNull(IntentCompat.getParcelableExtra(intent, Intent.EXTRA_STREAM, Uri::class.java))
        Intent.ACTION_SEND_MULTIPLE ->
          (IntentCompat.getParcelableArrayListExtra(intent, Intent.EXTRA_STREAM, Uri::class.java) as List<*>?).orEmpty().filterIsInstance<Uri>()
        else -> return
      }
      val text = if (uris.isEmpty()) intent?.getCharSequenceExtra(Intent.EXTRA_TEXT)?.toString() else null
      thread {
        runCatching {
          val paths = resolveAll(ctx, uris, false).toMutableList()
          if (!text.isNullOrEmpty()) paths += copyTo(ctx, "Shared text.txt").apply { writeText(text) }.absolutePath
          if (paths.isEmpty()) return@thread
          val dir = File(ctx.filesDir, "wirelink/outbox").apply { mkdirs() }
          val tmp = File(dir, "${UUID.randomUUID()}.tmp").apply { writeText(JSONArray(paths).toString()) }
          tmp.renameTo(File(dir, "${tmp.nameWithoutExtension}.json"))
        }.onFailure { tell(ctx, "WireLink could not take over what was shared.") }
      }
    } catch (e: Exception) {
      tell(ctx, "WireLink could not read what was shared.")
    }
  }

  private fun tell(ctx: Context, text: String) {
    Handler(Looper.getMainLooper()).post { Toast.makeText(ctx, text, Toast.LENGTH_LONG).show() }
  }

  private fun resolveAll(ctx: Context, uris: List<Uri>, picked: Boolean): List<String> {
    val paths = uris.mapNotNull { uri -> runCatching { resolve(ctx, uri, picked) }.getOrNull() }
    val missing = uris.size - paths.size
    if (missing > 0) tell(ctx, if (uris.size == 1) "This file could not be read." else "$missing of ${uris.size} files could not be read.")
    return paths
  }

  /**
   * The path of a file that another app handed over, or of a copy if it has none. Only files on
   * the shared storage count: an app could otherwise name WireLink's own private files. An app
   * can name photos that it may not read itself. They go nowhere until the user has seen them and
   * picked one of their own computers, and the app gets nothing back.
   */
  private fun resolve(ctx: Context, uri: Uri, picked: Boolean): String? {
    if (uri.scheme != "content" || uri.authority == "${ctx.packageName}.fileprovider") return null
    if (!picked) (ctx.contentResolver.openAssetFileDescriptor(uri, "r") ?: return null).close()
    val path = when {
      uri.authority == "com.android.externalstorage.documents" -> {
        val (volume, rest) = (DocumentsContract.getDocumentId(uri) + ":").split(":")
        if (volume == "primary") "${Environment.getExternalStorageDirectory()}/$rest" else "/storage/$volume/$rest"
      }
      uri.authority == "media" || uri.authority?.startsWith("com.android.providers.") == true -> ask(ctx, uri, "_data")
      else -> null
    }
    val file = path?.let { runCatching { File(it).canonicalFile }.getOrNull() }
    if (file != null && file.path.startsWith("/storage/") && file.isFile && file.canRead()) return file.path
    val to = copyTo(ctx, ask(ctx, uri, OpenableColumns.DISPLAY_NAME) ?: "file")
    try {
      ctx.contentResolver.openInputStream(uri)!!.use { from ->
        to.outputStream().use { out ->
          val part = ByteArray(1 shl 20)
          while (true) {
            val n = from.read(part)
            if (n < 0) break
            out.write(part, 0, n)
            if (to.usableSpace < SPARE) throw java.io.IOException("Storage is full")
          }
        }
      }
      return to.absolutePath
    } catch (e: Exception) {
      to.parentFile?.deleteRecursively()
      throw e
    }
  }

  private fun ask(ctx: Context, uri: Uri, column: String): String? =
    runCatching {
      ctx.contentResolver.query(uri, arrayOf(column), null, null, null)?.use { if (it.moveToFirst()) it.getString(0) else null }
    }.getOrNull()

  private fun copies(ctx: Context) = File(ctx.filesDir, "copies")

  private fun copyTo(ctx: Context, name: String): File {
    var clean = name.replace(Regex("[/\\\\\\x00-\\x1f]"), "_").trimStart('.').ifBlank { "file" }
    // File names may have 255 bytes. The end stays, for the sake of the extension.
    while (clean.toByteArray().size > 200) clean = clean.drop(1)
    return File(File(copies(ctx), UUID.randomUUID().toString()).apply { mkdirs() }, clean)
  }

  // ---- showing files -----------------------------------------------------------------------

  private fun view(ctx: Context, file: File): String {
    if (file.isDirectory) return folder(ctx, file)
    val uri = FileProvider.getUriForFile(ctx, "${ctx.packageName}.fileprovider", file)
    val type = MimeTypeMap.getSingleton().getMimeTypeFromExtension(file.extension.lowercase()) ?: "*/*"
    val intent = Intent(Intent.ACTION_VIEW).setDataAndType(uri, type).addFlags(Intent.FLAG_GRANT_READ_URI_PERMISSION)
    return if (start(ctx, intent)) "" else "!No app on this phone opens this kind of file."
  }

  private fun folder(ctx: Context, file: File): String {
    val dir = if (file.isDirectory) file else file.parentFile ?: file
    val main = Environment.getExternalStorageDirectory().path
    val card = dir.path.removePrefix("/storage/")
    val id = if (dir.path.startsWith(main)) "primary:" + dir.path.removePrefix(main).trimStart('/')
      else card.substringBefore('/') + ":" + card.substringAfter('/', "")
    val uri = DocumentsContract.buildDocumentUri("com.android.externalstorage.documents", id)
    val intent = Intent(Intent.ACTION_VIEW).setDataAndType(uri, DocumentsContract.Document.MIME_TYPE_DIR)
    return if (start(ctx, intent)) "" else "!The files are in ${dir.path}"
  }

  private fun scan(ctx: Context, file: File): String {
    thread {
      val files = file.walkTopDown().filter { it.isFile }.take(20_000).map { it.path }.toList()
      if (files.isNotEmpty()) MediaScannerConnection.scanFile(ctx, files.toTypedArray(), null, null)
    }
    return ""
  }

  // ---- staying on --------------------------------------------------------------------------

  private fun serve(ctx: Context): String {
    // Copies made for sending are kept for a while, because a transfer can be continued later.
    thread {
      val limit = System.currentTimeMillis() - 7L * 24 * 3600 * 1000
      copies(ctx).listFiles()?.filter { it.lastModified() < limit }?.forEach { it.deleteRecursively() }
    }
    serving = true
    ctx.startForegroundService(Intent(ctx, ReceiveService::class.java))
    return ""
  }

  private fun end(ctx: Context): String {
    ctx.stopService(Intent(ctx, ReceiveService::class.java))
    val screen = MainActivity.current
    if (screen != null) screen.runOnUiThread { screen.finishAndRemoveTask(); Process.killProcess(Process.myPid()) }
    else Process.killProcess(Process.myPid())
    return ""
  }
}
