package app.undertone.media

import android.app.Notification
import android.app.NotificationChannel
import android.app.NotificationManager
import android.app.PendingIntent
import android.app.Service
import android.content.BroadcastReceiver
import android.content.Context
import android.content.Intent
import android.content.IntentFilter
import android.content.pm.ServiceInfo
import android.graphics.Bitmap
import android.graphics.BitmapFactory
import android.media.AudioAttributes
import android.media.AudioFocusRequest
import android.media.AudioManager
import android.net.wifi.WifiManager
import android.os.Build
import android.os.Handler
import android.os.IBinder
import android.os.Looper
import android.os.PowerManager
import android.support.v4.media.MediaMetadataCompat
import android.support.v4.media.session.MediaSessionCompat
import android.support.v4.media.session.PlaybackStateCompat
import androidx.core.app.NotificationCompat
import androidx.core.app.ServiceCompat
import androidx.core.content.ContextCompat
import java.net.URL
import java.util.concurrent.Executors
import androidx.media.app.NotificationCompat as MediaNotification

/** Музыка играет в Rust; служба держит процесс живым и показывает плеер в шторке и на экране блокировки. */
class PlaybackService : Service() {
    companion object {
        @Volatile
        var instance: PlaybackService? = null

        @Volatile
        var pending: NowArgs? = null
        private const val CHANNEL = "playback"
        private const val ID = 1
    }

    private lateinit var session: MediaSessionCompat
    private lateinit var audio: AudioManager
    private var focus: AudioFocusRequest? = null
    private var wake: PowerManager.WakeLock? = null
    private var wifi: WifiManager.WifiLock? = null
    private val io = Executors.newSingleThreadExecutor()
    private val ui = Handler(Looper.getMainLooper())
    private var now = NowArgs()
    private var art: Bitmap? = null
    private var artOf = ""
    private var foreground = false
    private var resumeAfterCall = false

    /** Выдернули наушники — ставим паузу, а не играем на весь автобус. */
    private val noisy = object : BroadcastReceiver() {
        override fun onReceive(c: Context?, i: Intent?) {
            if (now.playing) MediaPlugin.send("pause")
        }
    }

    override fun onBind(intent: Intent?): IBinder? = null

    override fun onCreate() {
        super.onCreate()
        instance = this
        audio = getSystemService(Context.AUDIO_SERVICE) as AudioManager
        (getSystemService(Context.NOTIFICATION_SERVICE) as NotificationManager).createNotificationChannel(
            NotificationChannel(CHANNEL, "Воспроизведение", NotificationManager.IMPORTANCE_LOW).apply { setShowBadge(false) }
        )
        session = MediaSessionCompat(this, "Undertone").apply {
            setCallback(object : MediaSessionCompat.Callback() {
                override fun onPlay() = MediaPlugin.send("play")
                override fun onPause() = MediaPlugin.send("pause")
                override fun onStop() = MediaPlugin.send("pause")
                override fun onSkipToNext() = MediaPlugin.send("next")
                override fun onSkipToPrevious() = MediaPlugin.send("prev")
                override fun onSeekTo(pos: Long) = MediaPlugin.send("seek", pos / 1000.0)
                override fun onCustomAction(action: String?, extras: android.os.Bundle?) {
                    if (action == "like") MediaPlugin.send("like")
                }
            })
            isActive = true
        }
        wake = (getSystemService(Context.POWER_SERVICE) as PowerManager).newWakeLock(PowerManager.PARTIAL_WAKE_LOCK, "undertone:play").apply { setReferenceCounted(false) }
        @Suppress("DEPRECATION")
        wifi = (applicationContext.getSystemService(Context.WIFI_SERVICE) as WifiManager).createWifiLock(WifiManager.WIFI_MODE_FULL_HIGH_PERF, "undertone:play").apply { setReferenceCounted(false) }
        ContextCompat.registerReceiver(this, noisy, IntentFilter(AudioManager.ACTION_AUDIO_BECOMING_NOISY), ContextCompat.RECEIVER_NOT_EXPORTED)
    }

    override fun onStartCommand(intent: Intent?, flags: Int, startId: Int): Int {
        when (intent?.action) {
            "play", "pause", "next", "prev", "like" -> MediaPlugin.send(intent.action!!)
        }
        pending?.let { pending = null; apply(it) } ?: startFront()
        return START_NOT_STICKY
    }

    fun show(n: NowArgs) {
        ui.post { apply(n) }
    }

    private fun apply(n: NowArgs) {
        val was = now.playing
        now = n
        if (n.cover != artOf) {
            artOf = n.cover
            art = null
            loadArt(n.cover)
        }
        if (n.playing && !was) takeFocus()
        if (n.playing) {
            wake?.acquire(4 * 60 * 60 * 1000L)
            wifi?.acquire()
        } else {
            wake?.release()
            wifi?.release()
        }
        session.setMetadata(
            MediaMetadataCompat.Builder()
                .putString(MediaMetadataCompat.METADATA_KEY_TITLE, n.title)
                .putString(MediaMetadataCompat.METADATA_KEY_ARTIST, n.artist)
                .putString(MediaMetadataCompat.METADATA_KEY_ALBUM, n.album)
                .putLong(MediaMetadataCompat.METADATA_KEY_DURATION, (n.duration * 1000).toLong())
                .putBitmap(MediaMetadataCompat.METADATA_KEY_ALBUM_ART, art)
                .build()
        )
        session.setPlaybackState(
            PlaybackStateCompat.Builder()
                .setActions(
                    PlaybackStateCompat.ACTION_PLAY or PlaybackStateCompat.ACTION_PAUSE or PlaybackStateCompat.ACTION_PLAY_PAUSE or
                        PlaybackStateCompat.ACTION_SKIP_TO_NEXT or PlaybackStateCompat.ACTION_SKIP_TO_PREVIOUS or PlaybackStateCompat.ACTION_SEEK_TO
                )
                .addCustomAction("like", if (n.liked) "Убрать из любимых" else "Нравится", if (n.liked) R.drawable.ut_heart else R.drawable.ut_heart_off)
                .setState(if (n.playing) PlaybackStateCompat.STATE_PLAYING else PlaybackStateCompat.STATE_PAUSED, (n.position * 1000).toLong(), 1f)
                .build()
        )
        if (n.empty) {
            stopSelf()
            return
        }
        if (n.playing || !foreground) startFront()
        else {
            // на паузе уведомление можно смахнуть
            ServiceCompat.stopForeground(this, ServiceCompat.STOP_FOREGROUND_DETACH)
            foreground = false
            notifyNow()
        }
    }

    private fun startFront() {
        val type = if (Build.VERSION.SDK_INT >= 29) ServiceInfo.FOREGROUND_SERVICE_TYPE_MEDIA_PLAYBACK else 0
        try {
            ServiceCompat.startForeground(this, ID, build(), type)
            foreground = true
        } catch (e: Exception) {
            foreground = false
        }
    }

    private fun notifyNow() {
        try {
            (getSystemService(Context.NOTIFICATION_SERVICE) as NotificationManager).notify(ID, build())
        } catch (e: SecurityException) {
            // уведомления запрещены — музыка всё равно играет
        }
    }

    private fun act(name: String, code: Int): PendingIntent =
        PendingIntent.getService(this, code, Intent(this, PlaybackService::class.java).setAction(name), PendingIntent.FLAG_IMMUTABLE or PendingIntent.FLAG_UPDATE_CURRENT)

    private fun build(): Notification {
        val open = packageManager.getLaunchIntentForPackage(packageName)?.let {
            PendingIntent.getActivity(this, 0, it, PendingIntent.FLAG_IMMUTABLE or PendingIntent.FLAG_UPDATE_CURRENT)
        }
        return NotificationCompat.Builder(this, CHANNEL)
            .setSmallIcon(R.drawable.ut_note)
            .setContentTitle(now.title.ifEmpty { "Undertone" })
            .setContentText(now.artist)
            .setLargeIcon(art)
            .setContentIntent(open)
            .setOngoing(now.playing)
            .setShowWhen(false)
            .setVisibility(NotificationCompat.VISIBILITY_PUBLIC)
            .addAction(if (now.liked) R.drawable.ut_heart else R.drawable.ut_heart_off, "Нравится", act("like", 1))
            .addAction(R.drawable.ut_prev, "Назад", act("prev", 2))
            .addAction(if (now.playing) R.drawable.ut_pause else R.drawable.ut_play, if (now.playing) "Пауза" else "Играть", act(if (now.playing) "pause" else "play", 3))
            .addAction(R.drawable.ut_next, "Дальше", act("next", 4))
            .setStyle(MediaNotification.MediaStyle().setMediaSession(session.sessionToken).setShowActionsInCompactView(1, 2, 3))
            .build()
    }

    private fun loadArt(url: String) {
        if (url.isEmpty()) return
        io.execute {
            val b = try {
                if (url.startsWith("http")) URL(url).openStream().use { BitmapFactory.decodeStream(it) } else BitmapFactory.decodeFile(url)
            } catch (e: Exception) {
                null
            }
            ui.post {
                if (b != null && artOf == url) {
                    art = b
                    apply(now)
                }
            }
        }
    }

    /** Звонок или другой плеер — уступаем; позвонили и закончили — продолжаем. */
    private fun takeFocus() {
        val r = AudioFocusRequest.Builder(AudioManager.AUDIOFOCUS_GAIN)
            .setAudioAttributes(AudioAttributes.Builder().setUsage(AudioAttributes.USAGE_MEDIA).setContentType(AudioAttributes.CONTENT_TYPE_MUSIC).build())
            .setOnAudioFocusChangeListener({ change ->
                when (change) {
                    AudioManager.AUDIOFOCUS_LOSS -> {
                        resumeAfterCall = false
                        if (now.playing) MediaPlugin.send("pause")
                    }
                    AudioManager.AUDIOFOCUS_LOSS_TRANSIENT -> if (now.playing) {
                        resumeAfterCall = true
                        MediaPlugin.send("pause")
                    }
                    AudioManager.AUDIOFOCUS_GAIN -> if (resumeAfterCall) {
                        resumeAfterCall = false
                        MediaPlugin.send("play")
                    }
                }
            }, ui)
            .build()
        focus?.let { audio.abandonAudioFocusRequest(it) }
        focus = r
        audio.requestAudioFocus(r)
    }

    /** Смахнули приложение из списка недавних: на паузе — закрываемся, играет — играем дальше. */
    override fun onTaskRemoved(rootIntent: Intent?) {
        if (!now.playing) stopSelf()
    }

    override fun onDestroy() {
        instance = null
        unregisterReceiver(noisy)
        focus?.let { audio.abandonAudioFocusRequest(it) }
        wake?.release()
        wifi?.release()
        session.release()
        io.shutdown()
        ServiceCompat.stopForeground(this, ServiceCompat.STOP_FOREGROUND_REMOVE)
        super.onDestroy()
    }
}
