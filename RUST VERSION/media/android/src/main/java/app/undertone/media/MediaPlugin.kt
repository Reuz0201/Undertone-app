package app.undertone.media

import android.Manifest
import android.app.Activity
import android.content.Intent
import android.content.pm.PackageManager
import android.os.Build
import android.webkit.WebView
import androidx.activity.OnBackPressedCallback
import androidx.appcompat.app.AppCompatActivity
import androidx.core.app.ActivityCompat
import androidx.core.content.ContextCompat
import androidx.core.content.FileProvider
import app.tauri.annotation.Command
import app.tauri.annotation.InvokeArg
import app.tauri.annotation.TauriPlugin
import app.tauri.plugin.Channel
import app.tauri.plugin.Invoke
import app.tauri.plugin.JSObject
import app.tauri.plugin.Plugin
import java.io.File

@InvokeArg
class ListenArgs {
    lateinit var handler: Channel
}

@InvokeArg
class NowArgs {
    var title: String = ""
    var artist: String = ""
    var album: String = ""
    var cover: String = ""
    var playing: Boolean = false
    var liked: Boolean = false
    var position: Double = 0.0
    var duration: Double = 0.0
    var empty: Boolean = true
}

@InvokeArg
class InstallArgs {
    lateinit var path: String
}

@TauriPlugin
class MediaPlugin(private val activity: Activity) : Plugin(activity) {
    companion object {
        /** Нажатия из шторки и с наушников; живёт столько же, сколько процесс. */
        @Volatile
        var channel: Channel? = null

        fun send(action: String, value: Double = 0.0) {
            val o = JSObject()
            o.put("action", action)
            o.put("value", value)
            channel?.send(o)
        }
    }

    override fun load(webView: WebView) {
        super.load(webView)
        (activity as? AppCompatActivity)?.let { a ->
            // «Назад» листает страницы приложения, а не закрывает его посреди песни
            a.onBackPressedDispatcher.addCallback(a, object : OnBackPressedCallback(true) {
                override fun handleOnBackPressed() = send("back")
            })
        }
    }

    @Command
    fun listen(invoke: Invoke) {
        channel = invoke.parseArgs(ListenArgs::class.java).handler
        invoke.resolve()
    }

    @Command
    fun background(invoke: Invoke) {
        activity.moveTaskToBack(true)
        invoke.resolve()
    }

    /** Системное окно установки; если источник ещё не разрешён, Android сам предложит это сделать. */
    @Command
    fun install(invoke: Invoke) {
        try {
            val file = File(invoke.parseArgs(InstallArgs::class.java).path)
            val uri = FileProvider.getUriForFile(activity, activity.packageName + ".fileprovider", file)
            activity.startActivity(
                Intent(Intent.ACTION_VIEW)
                    .setDataAndType(uri, "application/vnd.android.package-archive")
                    .addFlags(Intent.FLAG_GRANT_READ_URI_PERMISSION)
            )
            invoke.resolve()
        } catch (e: Exception) {
            invoke.reject(e.message ?: "установка не открылась")
        }
    }

    private var asked = false

    @Command
    fun update(invoke: Invoke) {
        val now = invoke.parseArgs(NowArgs::class.java)
        if (now.playing && !asked && Build.VERSION.SDK_INT >= 33 &&
            ContextCompat.checkSelfPermission(activity, Manifest.permission.POST_NOTIFICATIONS) != PackageManager.PERMISSION_GRANTED
        ) {
            asked = true
            ActivityCompat.requestPermissions(activity, arrayOf(Manifest.permission.POST_NOTIFICATIONS), 71)
        }
        val running = PlaybackService.instance
        if (running != null) {
            running.show(now)
        } else if (now.playing) {
            PlaybackService.pending = now
            try {
                ContextCompat.startForegroundService(activity, Intent(activity, PlaybackService::class.java))
            } catch (e: Exception) {
                // из фона Android 12+ службу запустить не даёт — запустим при следующем обновлении
                PlaybackService.pending = null
            }
        }
        invoke.resolve()
    }
}
