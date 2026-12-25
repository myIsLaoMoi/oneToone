package icu.pokeking.transfer

import android.Manifest
import android.content.Context
import android.content.Intent
import android.net.Uri
import android.os.Build
import android.os.Bundle
import android.provider.OpenableColumns
import android.text.format.Formatter
import androidx.activity.ComponentActivity
import androidx.activity.compose.rememberLauncherForActivityResult
import androidx.activity.compose.setContent
import androidx.activity.enableEdgeToEdge
import androidx.activity.result.contract.ActivityResultContracts.*
import androidx.compose.foundation.background
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.foundation.verticalScroll
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.filled.*
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.input.KeyboardType
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.withContext

class MainActivity : ComponentActivity() {
    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        enableEdgeToEdge()
        TransferService.restore(this)
        setContent {
            MaterialTheme(colorScheme = lightColorScheme(
                primary = Color(0xFF2353C8), onPrimary = Color.White,
                primaryContainer = Color(0xFFE3EBFF), onPrimaryContainer = Color(0xFF143A96),
                background = Color(0xFFF3F6FB), surface = Color.White,
                onSurface = Color(0xFF172747), onBackground = Color(0xFF172747),
                onSurfaceVariant = Color(0xFF526382), outline = Color(0xFFA9B7D0)
            )) { TransferApp() }
        }
    }
}

@Composable
private fun TransferApp() {
    val context = LocalContext.current
    val prefs = remember { context.getSharedPreferences("server", Context.MODE_PRIVATE) }
    var base by rememberSaveable { mutableStateOf(prefs.getString("url", "").orEmpty()) }
    var settings by rememberSaveable { mutableStateOf(base.isEmpty()) }
    var sending by rememberSaveable { mutableStateOf(true) }
    var files by rememberSaveable { mutableStateOf(arrayListOf<Uri>()) }
    var code by rememberSaveable { mutableStateOf("") }
    var relay by rememberSaveable { mutableStateOf(false) }
    val job by TransferService.state.collectAsStateWithLifecycle()
    val picker = rememberLauncherForActivityResult(OpenMultipleDocuments()) {
        if (it.isNotEmpty()) files = ArrayList((files + it).distinct())
    }
    val tree = rememberLauncherForActivityResult(OpenDocumentTree()) {
        if (it != null) TransferService.save(context, it)
    }
    val notify = rememberLauncherForActivityResult(RequestPermission()) {}
    val idle = job == JobState()
    val colors = MaterialTheme.colorScheme

    Surface(color = colors.background, modifier = Modifier.fillMaxSize()) {
        Box(Modifier.safeDrawingPadding().imePadding(), contentAlignment = Alignment.TopCenter) {
            Column(Modifier.widthIn(max = 580.dp).fillMaxWidth().verticalScroll(rememberScrollState())
                .padding(horizontal = 20.dp, vertical = 22.dp), verticalArrangement = Arrangement.spacedBy(20.dp)) {
                Row(verticalAlignment = Alignment.CenterVertically) {
                    Box(Modifier.size(44.dp).background(colors.primary, RoundedCornerShape(14.dp)),
                        contentAlignment = Alignment.Center) {
                        Icon(painterResource(R.drawable.ic_transfer), null, tint = Color.White)
                    }
                    Spacer(Modifier.width(12.dp))
                    Column(Modifier.weight(1f)) {
                        Text("文件快传", fontSize = 23.sp, fontWeight = FontWeight.Bold)
                        Text(Uri.parse(base).authority ?: "尚未设置服务器", fontSize = 13.sp,
                            maxLines = 1, overflow = TextOverflow.Ellipsis, color = colors.onSurfaceVariant)
                    }
                    IconButton(enabled = idle, onClick = { settings = true }) {
                        Icon(Icons.Default.Settings, "服务器设置")
                    }
                }
                if (!idle) {
                    Status(job, onSave = { tree.launch(null) }, onReset = {
                        TransferService.reset(context)
                        files = arrayListOf()
                        code = ""
                    })
                } else {
                    Row(Modifier.fillMaxWidth().background(colors.primaryContainer, RoundedCornerShape(18.dp))
                        .padding(5.dp), horizontalArrangement = Arrangement.spacedBy(4.dp)) {
                        for (send in listOf(true, false)) {
                            val selected = send == sending
                            Button(onClick = { sending = send }, modifier = Modifier.weight(1f),
                                shape = RoundedCornerShape(14.dp),
                                colors = ButtonDefaults.buttonColors(
                                    containerColor = if (selected) colors.primary else Color.Transparent,
                                    contentColor = if (selected) Color.White else colors.onPrimaryContainer
                                )) { Text(if (send) "发送" else "接收", fontSize = 16.sp) }
                        }
                    }
                    Panel {
                        Text(if (sending) "选择要发送的文件" else "输入取件码", style = MaterialTheme.typography.titleLarge)
                        if (sending) {
                            OutlinedButton(modifier = Modifier.fillMaxWidth().height(64.dp),
                                shape = RoundedCornerShape(16.dp), onClick = { picker.launch(arrayOf("*/*")) }) {
                                Icon(Icons.Default.Add, null)
                                Text(if (files.isEmpty()) "  选择文件，可多选" else "  继续添加文件")
                            }
                            files.forEach { uri -> key(uri) {
                                SelectedFile(uri) { files = ArrayList(files - uri) }
                            } }
                            HorizontalDivider()
                            Row(verticalAlignment = Alignment.CenterVertically) {
                                Column(Modifier.weight(1f)) {
                                    Text("先上传到服务器", fontWeight = FontWeight.Medium)
                                    Hint(if (relay) "对方可稍后取件" else "优先直连，失败后自动中转")
                                }
                                Switch(checked = relay, onCheckedChange = { relay = it })
                            }
                        } else {
                            Hint("请与发送方使用同一台服务器")
                            OutlinedTextField(value = code, onValueChange = {
                                code = it.filter { c -> c in '0'..'9' }.take(6)
                            }, singleLine = true, modifier = Modifier.fillMaxWidth(),
                                shape = RoundedCornerShape(14.dp), placeholder = { Text("6 位数字") },
                                textStyle = MaterialTheme.typography.headlineMedium.copy(letterSpacing = 6.sp),
                                keyboardOptions = KeyboardOptions(keyboardType = KeyboardType.NumberPassword))
                        }
                        Button(modifier = Modifier.fillMaxWidth().height(54.dp),
                            enabled = base.isBlank() || if (sending) files.isNotEmpty() else code.length == 6,
                            onClick = {
                                if (base.isBlank()) settings = true
                                else {
                                    if (Build.VERSION.SDK_INT >= 33) notify.launch(Manifest.permission.POST_NOTIFICATIONS)
                                    TransferService.start(context, base, if (sending) files else emptyList(),
                                        if (sending) "" else code, sending && relay)
                                }
                            }) {
                            Text(if (base.isBlank()) "设置服务器" else if (sending) "开始发送" else "接收文件", fontSize = 16.sp)
                        }
                    }
                    Hint("文件会暂存在应用内，请预留足够空间。接收完成并通过 SHA-256 校验后，可选择保存目录。")
                    if (base.startsWith("http://")) {
                        Text("当前使用 HTTP，中转文件和取件码未加密。请仅在可信网络使用。", color = Color(0xFF994907), fontSize = 13.sp)
                    }
                }
            }
        }
    }
    if (settings && idle) {
        var value by rememberSaveable { mutableStateOf(base) }
        val url = value.trim().trimEnd('/')
        val valid = runCatching {
            val uri = java.net.URI(url)
            uri.scheme in listOf("http", "https") && !uri.host.isNullOrBlank() && uri.userInfo == null &&
                uri.query == null && uri.fragment == null && uri.port in -1..65535
        }.getOrDefault(false)
        AlertDialog(onDismissRequest = { settings = false }, title = { Text("服务器设置") },
            text = {
                Column(verticalArrangement = Arrangement.spacedBy(12.dp)) {
                    Hint("填写手机可以访问的文件快传服务器地址，建议使用 HTTPS。")
                    OutlinedTextField(value, onValueChange = { value = it }, singleLine = true,
                        label = { Text("服务器地址") }, placeholder = { Text("http://192.168.1.10:8791") },
                        keyboardOptions = KeyboardOptions(keyboardType = KeyboardType.Uri),
                        isError = value.isNotBlank() && !valid)
                    if (value.isNotBlank() && !valid) Hint("请输入以 https:// 或 http:// 开头的地址")
                }
            },
            confirmButton = { TextButton(enabled = valid, onClick = {
                prefs.edit().putString("url", url).apply()
                base = url
                settings = false
            }) { Text("保存") } },
            dismissButton = { TextButton(onClick = { settings = false }) { Text("取消") } })
    }
}

@Composable
private fun SelectedFile(uri: Uri, remove: () -> Unit) {
    val resolver = LocalContext.current.contentResolver
    val details by produceState("正在读取文件信息", uri) {
        value = withContext(Dispatchers.IO) {
            runCatching {
                resolver.query(uri, arrayOf(OpenableColumns.DISPLAY_NAME), null, null, null)
                    ?.use { if (it.moveToFirst()) it.getString(0) else null }
            }.getOrNull() ?: "无法读取文件，请重新选择"
        }
    }
    Row(verticalAlignment = Alignment.CenterVertically) {
        Text(details, Modifier.weight(1f), maxLines = 2, overflow = TextOverflow.Ellipsis)
        IconButton(onClick = remove) { Icon(Icons.Default.Close, "移除文件") }
    }
}

@Composable
private fun Panel(body: @Composable ColumnScope.() -> Unit) {
    Surface(shape = RoundedCornerShape(24.dp), color = MaterialTheme.colorScheme.surface) {
        Column(Modifier.fillMaxWidth().padding(20.dp), verticalArrangement = Arrangement.spacedBy(16.dp), content = body)
    }
}

@Composable
private fun Hint(text: String) {
    Text(text, color = MaterialTheme.colorScheme.onSurfaceVariant, fontSize = 14.sp, lineHeight = 21.sp)
}

@Composable
private fun Status(job: JobState, onSave: () -> Unit, onReset: () -> Unit) {
    val context = LocalContext.current
    val s = job.snapshot
    var discard by remember { mutableStateOf(false) }
    fun size(bytes: Long) = Formatter.formatShortFileSize(context, bytes)
    Panel {
        if (job.sending && !job.failed && s != null && s.code.isNotEmpty() &&
            (!s.complete || s.relayed)) {
            Hint("取件码")
            Text(s.code, color = MaterialTheme.colorScheme.primary, fontWeight = FontWeight.Bold,
                fontSize = 38.sp, letterSpacing = 6.sp)
            OutlinedButton(onClick = {
                val share = Intent(Intent.ACTION_SEND).setType("text/plain")
                    .putExtra(Intent.EXTRA_TEXT, "文件快传  ${s.code}\n${job.base}/#/receive?c=${s.code}")
                context.startActivity(Intent.createChooser(share, "分享取件码"))
            }) { Icon(Icons.Default.Share, null); Text("  分享链接") }
        }
        Text(job.message, fontSize = 18.sp, fontWeight = FontWeight.Medium,
            color = if (job.failed) MaterialTheme.colorScheme.error else MaterialTheme.colorScheme.onSurface)
        if (job.busy && !job.exporting && s != null && s.total > 0 && s.transferred > 0) {
            val progress = (s.transferred.toDouble() / s.total).toFloat().coerceIn(0f, 1f)
            LinearProgressIndicator(progress = { progress }, modifier = Modifier.fillMaxWidth())
            Hint("${size(s.transferred)} / ${size(s.total)}   ·   ${size(s.speed)}/秒")
        } else if (job.busy) LinearProgressIndicator(Modifier.fillMaxWidth())
        val names = s?.names ?: job.pending
        if (names.isNotEmpty()) {
            HorizontalDivider()
            Hint("共 ${names.size} 个文件" + if (s == null) "" else "   ·   ${size(s.total)}")
            names.forEach { Text(it, maxLines = 2, overflow = TextOverflow.Ellipsis) }
        }
        if (job.busy) {
            OutlinedButton(onClick = { TransferService.stop(context) }) { Text("停止") }
        } else if (job.pending.isNotEmpty()) {
            Button(onClick = onSave, modifier = Modifier.fillMaxWidth().height(52.dp)) { Text("选择目录并保存") }
            TextButton(onClick = { discard = true }) { Text("放弃保存") }
        } else {
            Button(onClick = onReset, modifier = Modifier.fillMaxWidth()) { Text("返回首页") }
        }
    }
    if (discard) AlertDialog(onDismissRequest = { discard = false },
        title = { Text("放弃保存？") }, text = { Text("这会删除本次接收的临时文件。") },
        confirmButton = { TextButton(onClick = onReset) { Text("删除临时文件") } },
        dismissButton = { TextButton(onClick = { discard = false }) { Text("取消") } })
}
