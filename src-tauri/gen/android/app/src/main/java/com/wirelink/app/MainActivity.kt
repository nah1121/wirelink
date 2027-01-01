package com.wirelink.app

import android.content.Intent
import android.os.Bundle
import android.view.View
import android.webkit.WebView
import androidx.activity.OnBackPressedCallback
import androidx.activity.enableEdgeToEdge
import androidx.activity.result.contract.ActivityResultContracts
import androidx.core.view.ViewCompat
import androidx.core.view.WindowCompat
import androidx.core.view.WindowInsetsCompat
import androidx.core.view.updatePadding

class MainActivity : TauriActivity() {
  companion object {
    /** The open screen, if there is one. */
    @Volatile var current: MainActivity? = null
    @Volatile var inFront = false
    /** Also true next to another app in split screen. */
    @Volatile var visible = false
  }

  override val handleBackNavigation = false

  private val picker = registerForActivityResult(ActivityResultContracts.OpenMultipleDocuments()) { uris ->
    Phone.chosen(applicationContext, uris)
  }

  override fun onCreate(savedInstanceState: Bundle?) {
    enableEdgeToEdge()
    super.onCreate(savedInstanceState)
    current = this
    // Keeps the app clear of the system bars, the camera and the keyboard on every Android version.
    val content = findViewById<View>(android.R.id.content)
    ViewCompat.setOnApplyWindowInsetsListener(content) { v, insets ->
      val i = insets.getInsets(
        WindowInsetsCompat.Type.systemBars() or WindowInsetsCompat.Type.displayCutout() or WindowInsetsCompat.Type.ime()
      )
      v.updatePadding(i.left, i.top, i.right, i.bottom)
      WindowInsetsCompat.CONSUMED
    }
    look(Phone.isDark(this))
    // Reopened from the recent apps, the old "share" would be sent a second time.
    val old = intent.flags and Intent.FLAG_ACTIVITY_LAUNCHED_FROM_HISTORY != 0
    if (savedInstanceState == null && !old) Phone.shared(applicationContext, intent)
  }

  override fun onNewIntent(intent: Intent) {
    super.onNewIntent(intent)
    Phone.shared(applicationContext, intent)
  }

  override fun onResume() {
    super.onResume()
    inFront = true
    // Android drops it while notifications are not allowed, and the user can swipe it away.
    ReceiveService.again()
  }

  override fun onStart() {
    super.onStart()
    visible = true
  }

  override fun onStop() {
    if (current === this) visible = false
    super.onStop()
  }

  override fun onPause() {
    inFront = false
    super.onPause()
  }

  override fun onDestroy() {
    if (current === this) current = null
    if (isFinishing) Phone.chosen(applicationContext, emptyList())
    super.onDestroy()
  }

  override fun onWebViewCreate(webView: WebView) {
    onBackPressedDispatcher.addCallback(this, object : OnBackPressedCallback(true) {
      override fun handleOnBackPressed() {
        // The interface closes a window or goes up a folder first. After that, back leaves the app running.
        webView.evaluateJavascript("!!(window.wirelinkBack && window.wirelinkBack())") { done ->
          if (done != "true") moveTaskToBack(true)
        }
      }
    })
  }

  /**
   * Android ended the process that draws the page, usually to get memory back. Without this, it
   * would end the whole app and with it the transfers. Called from RustWebViewClient, see
   * .cargo/config.toml.
   */
  fun pageGone() {
    val again = inFront
    finish()
    if (again) startActivity(Intent(applicationContext, MainActivity::class.java).addFlags(Intent.FLAG_ACTIVITY_NEW_TASK))
  }

  fun pick() = picker.launch(arrayOf("*/*"))

  fun look(dark: Boolean) {
    val color = if (dark) 0xFF000000.toInt() else 0xFFF6F8FA.toInt()
    window.decorView.setBackgroundColor(color)
    WindowCompat.getInsetsController(window, window.decorView).apply {
      isAppearanceLightStatusBars = !dark
      isAppearanceLightNavigationBars = !dark
    }
  }
}
