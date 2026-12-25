package icu.pokeking.transfer

import android.app.*
import android.content.Context
import android.content.Intent
import android.net.Uri
import android.os.Build
import android.provider.OpenableColumns
import androidx.core.app.NotificationCompat
import androidx.core.app.ServiceCompat
import androidx.core.content.ContextCompat
import androidx.documentfile.provider.DocumentFile
import icu.pokeking.transfer.core.Snapshot
import icu.pokeking.transfer.core.Source
import icu.pokeking.transfer.core.Transfer
import java.io.File
import kotlinx.coroutines.*
import kotlinx.coroutines.flow.MutableStateFlow
import org.json.JSONArray

data class JobState(
    val busy: Boolean = false,
    val message: String = "",
    val snapshot: Snapshot? = null,
    val pending: List<String> = emptyList(),
    val failed: Boolean = false,
    val sending: Boolean = false,
    val base: String = "",
    val exporting: Boolean = false,
)

class TransferService : Service() {
    companion object {
        private const val CHANNEL = "transfers"
        private const val NOTIFICATION = 20
        private const val STOP = "stop"
        private const val EXPORT = "export"
        val state = MutableStateFlow(JobState())

        private fun folder(context: Context) = File(context.filesDir, "transfer")
        private fun manifest(context: Context) = File(folder(context), "verified.json")

        fun restore(context: Context) {
            if (state.value != JobState()) return
            val saved = manifest(context)
            if (saved.exists()) {
                val names = runCatching {
                    val list = JSONArray(saved.readText())
                    List(list.length()) { list.getString(it) }
                }.getOrNull() ?: return
                state.value = JobState(message = "已校验，请选择保存位置", pending = names)
            }
        }

        fun reset(context: Context) {
            if (state.value.busy) return
            folder(context).deleteRecursively()
            state.value = JobState()
        }

        fun start(context: Context, base: String, files: List<Uri>, code: String, relay: Boolean) {
            if (state.value.busy || state.value.pending.isNotEmpty()) return
            val intent = Intent(context, TransferService::class.java)
                .putExtra("base", base).putExtra("code", code).putExtra("relay", relay)
                .putStringArrayListExtra("files", ArrayList(files.map { it.toString() }))
            ContextCompat.startForegroundService(context, intent)
        }

        fun save(context: Context, tree: Uri) {
            ContextCompat.startForegroundService(context, Intent(context, TransferService::class.java)
                .setAction(EXPORT).setData(tree))
        }

        fun stop(context: Context) {
            context.startService(Intent(context, TransferService::class.java).setAction(STOP))
        }
    }

    private val scope = CoroutineScope(SupervisorJob() + Dispatchers.Main.immediate)
    private var active: Transfer? = null
    @Volatile private var stopped = false
    private val notifications by lazy { getSystemService(NotificationManager::class.java) }

    override fun onBind(intent: Intent?) = null

    override fun onCreate() {
        super.onCreate()
        if (Build.VERSION.SDK_INT >= 26) {
            notifications.createNotificationChannel(NotificationChannel(
                CHANNEL, "文件传输", NotificationManager.IMPORTANCE_LOW))
        }
    }

    private fun notification(job: JobState): Notification {
        val open = PendingIntent.getActivity(this, 0, Intent(this, MainActivity::class.java)
            .addFlags(Intent.FLAG_ACTIVITY_SINGLE_TOP), PendingIntent.FLAG_IMMUTABLE)
        val stop = PendingIntent.getService(this, 1, Intent(this, TransferService::class.java)
            .setAction(STOP), PendingIntent.FLAG_IMMUTABLE)
        val builder = NotificationCompat.Builder(this, CHANNEL)
            .setSmallIcon(R.drawable.ic_transfer).setContentTitle("文件快传")
            .setContentText(job.message).setContentIntent(open).setOnlyAlertOnce(true)
            .setOngoing(job.busy).setAutoCancel(!job.busy)
        if (job.busy) {
            val s = job.snapshot
            val percent = if (s != null && s.total > 0) (s.transferred * 100.0 / s.total).toInt() else 0
            builder.setProgress(100, percent, percent == 0).addAction(0, "停止", stop)
        }
        return builder.build()
    }

    override fun onStartCommand(intent: Intent, flags: Int, startId: Int): Int {
        if (intent.action == STOP) {
            stopped = true
            active?.cancel()
            if (!state.value.busy) stopSelf()
            return START_NOT_STICKY
        }
        if (state.value.busy) return START_NOT_STICKY
        stopped = false
        val exporting = intent.action == EXPORT
        val input = intent.getStringArrayListExtra("files").orEmpty()
        val job = if (exporting) state.value.copy(busy = true, exporting = true, message = "正在保存文件")
            else JobState(busy = true, message = "正在准备文件", sending = input.isNotEmpty(),
                base = intent.getStringExtra("base").orEmpty())
        state.value = job
        startForeground(NOTIFICATION, notification(job))
        scope.launch {
            try {
                if (exporting) {
                    withContext(Dispatchers.IO) { export(checkNotNull(intent.data), job.pending) }
                    state.value = JobState(message = "文件已保存")
                } else {
                    transfer(job, input, intent.getStringExtra("code").orEmpty(), intent.getBooleanExtra("relay", false))
                }
            } catch (e: Exception) {
                state.value = state.value.copy(busy = false, failed = true, exporting = false,
                    message = if (stopped) "已停止" else e.message ?: "文件操作失败")
            } catch (e: LinkageError) {
                state.value = JobState(failed = true, message = "无法加载传输组件，请检查安装包")
            } finally {
                active?.destroy()
                active = null
                if (state.value.pending.isEmpty()) folder(this@TransferService).deleteRecursively()
                ServiceCompat.stopForeground(this@TransferService, ServiceCompat.STOP_FOREGROUND_REMOVE)
                if (Build.VERSION.SDK_INT < 33 || checkSelfPermission(android.Manifest.permission.POST_NOTIFICATIONS) ==
                    android.content.pm.PackageManager.PERMISSION_GRANTED) {
                    notifications.notify(NOTIFICATION, notification(state.value))
                }
                stopSelf()
            }
        }
        return START_NOT_STICKY
    }

    private suspend fun transfer(job: JobState, input: List<String>, code: String, relay: Boolean) {
        val dir = folder(this)
        val engine = withContext(Dispatchers.IO) { Transfer() }
        active = engine
        val sources = withContext(Dispatchers.IO) {
            check(dir.deleteRecursively() && dir.mkdirs()) { "无法创建临时目录" }
            input.mapIndexed { i, value ->
                val uri = Uri.parse(value)
                val name = contentResolver.query(uri, arrayOf(OpenableColumns.DISPLAY_NAME), null, null, null)
                    ?.use { if (it.moveToFirst()) it.getString(0) else null } ?: "文件${i + 1}"
                state.value = job.copy(message = "正在读取 ${i + 1} / ${input.size}")
                checkNotNull(contentResolver.openInputStream(uri)).use { stream ->
                    File(dir, "$i.part").outputStream().use { copy(stream, it) }
                }
                Source(name, contentResolver.getType(uri) ?: "application/octet-stream")
            }
        }
        coroutineScope {
            val worker = async(Dispatchers.IO) { engine.run(job.base, dir.path, sources, code, relay) }
            var tick = 0
            while (worker.isActive) {
                val s = engine.snapshot()
                state.value = job.copy(message = s.message.ifBlank { "正在连接" }, snapshot = s)
                if (++tick % 4 == 0) notifications.notify(NOTIFICATION, notification(state.value))
                delay(250)
            }
            worker.await()
        }
        val result = engine.snapshot()
        val pending = if (result.complete && !job.sending) result.names else emptyList()
        if (pending.isNotEmpty()) manifest(this).writeText(JSONArray(pending).toString())
        state.value = job.copy(busy = false, snapshot = result, failed = result.failed,
            pending = pending, message = result.message)
    }

    private fun copy(input: java.io.InputStream, output: java.io.OutputStream) {
        val buffer = ByteArray(256 * 1024)
        while (true) {
            check(!stopped) { "已停止" }
            val count = input.read(buffer)
            if (count < 0) break
            output.write(buffer, 0, count)
        }
    }

    private fun export(tree: Uri, names: List<String>) {
        val dir = checkNotNull(DocumentFile.fromTreeUri(this, tree)) { "无法打开目录" }
        names.forEachIndexed { idx, original ->
            val safe = original.map { if (it == '/' || it == '\\' || it.isISOControl()) '_' else it }
                .joinToString("").trim(' ', '.').ifEmpty { "文件${idx + 1}" }
            val file = checkNotNull(dir.createFile("application/octet-stream", safe)) { "目录不可写" }
            try {
                File(folder(this), "$idx.part").inputStream().use { input ->
                    checkNotNull(contentResolver.openOutputStream(file.uri)).use { copy(input, it) }
                }
            } catch (e: Exception) {
                file.delete()
                throw e
            }
        }
    }

    override fun onTimeout(startId: Int, fgsType: Int) {
        stopped = true
        active?.cancel()
        stopSelf()
    }

    override fun onDestroy() {
        stopped = true
        active?.cancel()
        scope.cancel()
        super.onDestroy()
    }
}
