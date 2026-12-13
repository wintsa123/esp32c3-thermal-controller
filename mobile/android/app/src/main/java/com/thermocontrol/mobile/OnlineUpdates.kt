package com.thermocontrol.mobile

import android.content.Context
import android.os.Build
import android.os.SystemClock
import org.json.JSONObject
import java.io.ByteArrayOutputStream
import java.io.File
import java.io.InputStream
import java.net.URI
import java.nio.file.Files
import java.nio.file.StandardCopyOption
import java.security.KeyFactory
import java.security.MessageDigest
import java.security.Signature
import java.security.interfaces.ECPublicKey
import java.security.spec.X509EncodedKeySpec
import java.time.Instant
import java.util.Base64
import java.util.UUID
import java.util.zip.ZipInputStream
import javax.net.ssl.HttpsURLConnection

internal class UpdateFailure(message: String) : Exception(message)

internal class OnlineUpdates(private val context: Context) {
    data class Artifact(
        val kind: String, val version: String, val revision: Int, val minApk: Int,
        val path: String, val size: Int, val hash: String, val minFirmware: String = ""
    ) {
        fun metadata(): JSONObject = JSONObject().put("version", version).put("revision", revision)
            .put("minApk", minApk).put("path", path).put("size", size).put("sha256", hash)
            .put("minFirmware", minFirmware)
    }

    private val prefs = context.getSharedPreferences("online_updates", Context.MODE_PRIVATE)
    private val root = File(context.filesDir, "updates")
    private val manifest = runCatching { URI(BuildConfig.UPDATE_MANIFEST_URL) }.getOrNull()?.takeIf {
        it.scheme == "https" && !it.host.isNullOrBlank() && it.userInfo == null &&
            it.rawQuery == null && it.rawFragment == null && it.path.endsWith("/manifest.json")
    }
    private val configured = manifest != null && BuildConfig.UPDATE_PUBLIC_KEY.isNotEmpty()
    @Volatile private var releases = emptyMap<String, Artifact>()

    fun runtime(page: Artifact?): JSONObject = JSONObject().put("configured", configured)
        .put("apkVersion", BuildConfig.VERSION_NAME).put("apkCode", BuildConfig.VERSION_CODE)
        .put("htmlRevision", page?.revision ?: BuildConfig.WEB_REVISION)
        .put("htmlVersion", page?.version ?: BuildConfig.VERSION_NAME)

    @Volatile private var releasesExpiry = Instant.EPOCH

    fun check(page: Artifact?, firmware: String?): JSONObject {
        if (!configured) return runtime(page)
        releases = emptyMap()
        val envelope = JSONObject(String(fetchManifest(), Charsets.UTF_8))
        val decoder = Base64.getDecoder()
        val payload = decoder.decode(envelope.getString("payload"))
        val key = KeyFactory.getInstance("EC").generatePublic(X509EncodedKeySpec(decoder.decode(BuildConfig.UPDATE_PUBLIC_KEY)))
        if (key !is ECPublicKey || key.params.order != P256_ORDER) throw UpdateFailure("更新公钥格式无效。")
        val verify = Signature.getInstance("SHA256withECDSA")
        verify.initVerify(key)
        verify.update(payload)
        if (!verify.verify(decoder.decode(envelope.getString("signature")))) throw UpdateFailure("更新清单签名无效。")
        val data = JSONObject(String(payload, Charsets.UTF_8))
        if (data.optInt("schemaVersion") != 1 || data.optString("product") != PRODUCT) throw UpdateFailure("更新清单不适用于此 App。")
        val sequence = data.getLong("sequence")
        val hash = sha256(payload)
        val expiry = Instant.parse(data.getString("expiresAt"))
        if (expiry <= Instant.now()) throw UpdateFailure("更新清单已过期，请检查手机时间。")
        val previous = prefs.getLong("sequence", 0)
        if (sequence <= 0 || sequence < previous || (sequence == previous && hash != prefs.getString("manifestHash", null))) {
            throw UpdateFailure("更新清单序号无效或已回退。")
        }
        val verified = KINDS.mapNotNull { kind -> data.optJSONObject(kind)?.let { kind to parse(kind, it) } }.toMap()
        if (!prefs.edit().putLong("sequence", sequence).putString("manifestHash", hash).commit()) throw UpdateFailure("无法保存更新检查结果。")
        releasesExpiry = expiry
        releases = verified
        return snapshot(page, firmware)
    }

    fun snapshot(page: Artifact?, firmware: String?): JSONObject = runtime(page).apply {
        for (kind in KINDS) {
            val remote = releases[kind]?.takeIf { releasesExpiry > Instant.now() }
            val cached = stored(kind)?.takeIf { newer(it, page, firmware) && inStorage(it) }
            val candidate = remote?.takeIf { newer(it, page, firmware, checkNative = false) } ?: cached ?: continue
            val compatible = newer(candidate, page, firmware) && (kind != "html" || !rejectedHtml(candidate))
            put(kind, JSONObject().put("version", candidate.version).put("revision", candidate.revision)
                .put("size", candidate.size).put("compatible", compatible)
                .put("downloaded", cached == candidate))
        }
    }

    fun download(
        kind: String, revision: Int, version: String, page: Artifact?, firmware: String?,
        force: Boolean = false, progress: (Int) -> Unit
    ): Artifact {
        val asset = releases[kind]?.takeIf { releasesExpiry > Instant.now() && it.revision == revision && it.version == version }
            ?: throw UpdateFailure("发布版本已变更，请重新检查。")
        if (!newer(asset, page, firmware)) throw UpdateFailure("此更新不适用于当前版本或设备。")
        if (!force && stored(kind) == asset && inStorage(asset)) {
            if (kind == "html") return asset
            val file = if (kind == "apk") apkFile(asset) else firmwareFile()
            if (runCatching { verifyCached(file, asset) }.isSuccess) return asset
        }
        if (kind == "html" && rejectedHtml(asset)) throw UpdateFailure("此 HTML 版本未能启动，请等待新版。")
        if (!root.isDirectory && !root.mkdirs()) throw UpdateFailure("无法准备更新存储目录。")
        val part = File.createTempFile("download-", ".part", root)
        try {
            val digest = MessageDigest.getInstance("SHA-256")
            withHttp(artifactUri(asset.path)) { connection ->
                val declared = connection.contentLengthLong
                if (declared != -1L && declared != asset.size.toLong()) throw UpdateFailure("文件大小与发布清单不符。")
                var received = 0
                var previous = -1
                val deadline = SystemClock.elapsedRealtime() + DOWNLOAD_LIMIT_MS
                connection.inputStream.use { input -> part.outputStream().use { output ->
                    val buffer = ByteArray(32768)
                    while (true) {
                        if (Thread.currentThread().isInterrupted || SystemClock.elapsedRealtime() > deadline) throw UpdateFailure("更新下载超时或被中断。")
                        val count = input.read(buffer)
                        if (count < 0) break
                        received += count
                        if (received > asset.size) throw UpdateFailure("文件大小超过发布清单。")
                        digest.update(buffer, 0, count)
                        output.write(buffer, 0, count)
                        val percent = received * 100L / asset.size
                        if (percent.toInt() != previous) { previous = percent.toInt(); progress(previous) }
                    }
                } }
                if (received != asset.size || hex(digest.digest()) != asset.hash) throw UpdateFailure("文件长度或 SHA-256 校验失败。")
            }
            when (kind) {
                "html" -> unpackWeb(part, asset)
                "apk" -> {
                    @Suppress("DEPRECATION")
                    val info = context.packageManager.getPackageArchiveInfo(part.path, 0)
                    @Suppress("DEPRECATION")
                    val code = if (Build.VERSION.SDK_INT >= 28) info?.longVersionCode else info?.versionCode?.toLong()
                    if (info?.packageName != BuildConfig.APPLICATION_ID || code != asset.revision.toLong() ||
                        info.versionName != asset.version) {
                        throw UpdateFailure("APK 的包名或版本与发布清单不符。")
                    }
                    replace(part, apkFile(asset))
                    // 安装器 URI 与已校验文件绑定，避免误读成另一版本。
                    root.listFiles()?.filter { it != apkFile(asset) && APK_FILENAME.matches(it.name) }
                        ?.forEach { it.delete() }
                }
                "firmware" -> {
                    // ESP32-C3 应用镜像：镜像头、芯片 ID 和 app 描述符。
                    val header = part.inputStream().use { it.readBoundedPrefix(36) }
                    if (header.size != 36 || header[0] != 0xe9.toByte() || header[12] != 5.toByte() ||
                        header[13] != 0.toByte() || !header.copyOfRange(32, 36).contentEquals(APP_DESC_MAGIC)) {
                        throw UpdateFailure("下载文件不是 ESP32 OTA 应用镜像。")
                    }
                    replace(part, firmwareFile())
                }
            }
            if (!prefs.edit().putString("downloaded-$kind", asset.metadata().toString()).commit()) throw UpdateFailure("无法保存下载记录。")
            return asset
        } finally { part.delete() }
    }

    fun cachedApk(): File {
        val asset = stored("apk")?.takeIf { newer(it, null, null) } ?: throw UpdateFailure("没有可安装的 APK 更新。")
        return apkFile(asset).also { verifyCached(it, asset) }
    }

    fun firmwareImage(version: String, revision: Int, firmware: String): ByteArray {
        val asset = stored("firmware")?.takeIf { it.version == version && it.revision == revision && newer(it, null, firmware) }
            ?: throw UpdateFailure("没有适用于该设备的已下载新版固件。")
        return firmwareFile().inputStream().use { it.readBounded(asset.size) }.also {
            if (it.size != asset.size || sha256(it) != asset.hash) throw UpdateFailure("已下载固件校验失败，请重新下载。")
        }
    }

    // 下载成功即暂存。当前页面不变；下一个打开周期或手动刷新才试运行。
    fun pendingWeb(current: Artifact?): Artifact? = stored("html")?.takeIf {
        newer(it, current, null) && inStorage(it) && !rejectedHtml(it)
    }

    fun startWeb(): Artifact? {
        val interrupted = prefs.getString("webTrial", null)
        if (interrupted != null) markRejected(interrupted)
        val active = activeWeb()
        return pendingWeb(active) ?: active
    }

    fun activeWeb(): Artifact? = readRecord("webActive", "html")?.takeIf { newer(it, null, null) && inStorage(it) && !rejectedHtml(it) }
    fun webDir(asset: Artifact) = File(root, "web-${asset.revision}-${asset.hash}")
    fun beginTrial(asset: Artifact): Boolean = prefs.edit().putString("webTrial", asset.hash).commit()
    fun acceptTrial(asset: Artifact): Boolean = prefs.edit().remove("webTrial").putString("webActive", asset.metadata().toString()).commit()
    fun rejectTrial(asset: Artifact) = markRejected(asset.hash)

    private fun markRejected(hash: String) {
        val rejected = prefs.getStringSet("webRejectedHashes", emptySet()).orEmpty() + hash
        prefs.edit().remove("webTrial").putStringSet("webRejectedHashes", rejected).commit()
    }

    private fun rejectedHtml(asset: Artifact) = asset.hash in prefs.getStringSet("webRejectedHashes", emptySet()).orEmpty()
    private fun stored(kind: String) = readRecord("downloaded-$kind", kind)
    private fun readRecord(key: String, kind: String) = runCatching { prefs.getString(key, null)?.let { parse(kind, JSONObject(it)) } }.getOrNull()
    private fun inStorage(asset: Artifact): Boolean = when (asset.kind) {
        "html" -> REQUIRED_WEB.all { File(webDir(asset), it).isFile }
        "apk" -> apkFile(asset).length() == asset.size.toLong()
        else -> firmwareFile().length() == asset.size.toLong()
    }
    private fun apkFile(asset: Artifact) = File(root, "apk-${asset.hash}.apk")
    private fun firmwareFile() = File(root, "firmware.bin")

    private fun newer(asset: Artifact, page: Artifact?, firmware: String?, checkNative: Boolean = true): Boolean {
        if (checkNative && asset.minApk > BuildConfig.VERSION_CODE) return false
        return when (asset.kind) {
            "apk" -> asset.revision > BuildConfig.VERSION_CODE
            "html" -> asset.revision > maxOf(page?.revision ?: 0, BuildConfig.WEB_REVISION)
            else -> firmware != null && compareVersion(asset.version, firmware) == 1 &&
                (compareVersion(firmware, asset.minFirmware) ?: -1) >= 0
        }
    }

    private fun parse(kind: String, json: JSONObject): Artifact {
        val asset = Artifact(kind, json.getString("version"), json.optInt("revision"), json.getInt("minApk"),
            json.getString("path"), json.getInt("size"), json.getString("sha256"), json.optString("minFirmware"))
        val maxSize = when (kind) { "firmware" -> 1_966_080; "html" -> 16 * 1024 * 1024; else -> 64 * 1024 * 1024 }
        if (!VERSION_LABEL.matches(asset.version) || asset.minApk < 1 || asset.size !in 1..maxSize ||
            !HASH.matches(asset.hash) || (kind != "firmware" && asset.revision < 1) ||
            (kind == "firmware" && (asset.revision != 0 || compareVersion(asset.version, asset.minFirmware) != 1))) {
            throw UpdateFailure("更新清单的 $kind 条目无效。")
        }
        artifactUri(asset.path)
        return asset
    }

    private fun artifactUri(path: String): URI {
        if (!FILE_NAME.matches(path) || path == "." || path == "..") throw UpdateFailure("更新文件地址无效。")
        return manifest?.resolve(path) ?: throw UpdateFailure("尚未配置更新源。")
    }

    private fun fetchManifest(): ByteArray = withHttp(manifest ?: throw UpdateFailure("尚未配置更新源。")) {
        it.inputStream.use { stream -> stream.readBounded(64 * 1024, SystemClock.elapsedRealtime() + 20000) }
    }

    private fun <T> withHttp(uri: URI, use: (HttpsURLConnection) -> T): T {
        // 仅由内置地址和同目录文件名构成。不开启重定向，不改变系统全局网络。
        val connection = (uri.toURL().openConnection() as HttpsURLConnection).apply {
            instanceFollowRedirects = false
            connectTimeout = 8000
            readTimeout = 8000
            useCaches = false
            setRequestProperty("Accept-Encoding", "identity")
        }
        try {
            val code = connection.responseCode
            if (code != 200) throw UpdateFailure("更新服务器返回 HTTP $code。")
            return use(connection)
        } finally { connection.disconnect() }
    }

    private fun unpackWeb(zip: File, asset: Artifact) {
        val destination = webDir(asset)
        // 每个目录由版本 + 摘要标识，绝不覆盖活动目录。
        if (inStorage(asset)) return
        val stage = File(root, "stage-${UUID.randomUUID()}")
        if (!stage.mkdir()) throw UpdateFailure("无法创建 HTML 暂存目录。")
        try {
            val seen = HashSet<String>()
            var bytes = 0L
            ZipInputStream(zip.inputStream().buffered()).use { input ->
                val buffer = ByteArray(16384)
                while (true) {
                    val entry = input.nextEntry ?: break
                    val path = entry.name.removeSuffix("/")
                    if (!path.split('/').all { FILE_NAME.matches(it) && it != "." && it != ".." } ||
                        !seen.add(path) || seen.size > 512 || path.length > 200) throw UpdateFailure("HTML 压缩包包含无效路径。")
                    val file = File(stage, path)
                    if (entry.isDirectory) {
                        if (input.read() != -1) throw UpdateFailure("HTML 压缩包目录项无效。")
                        file.mkdirs()
                        continue
                    }
                    file.parentFile?.mkdirs()
                    file.outputStream().buffered().use { output ->
                        while (true) {
                            val count = input.read(buffer)
                            if (count < 0) break
                            bytes += count
                            if (bytes > 32L * 1024 * 1024) throw UpdateFailure("HTML 解包后超过大小限制。")
                            output.write(buffer, 0, count)
                        }
                    }
                }
            }
            if (REQUIRED_WEB.any { !File(stage, it).isFile }) throw UpdateFailure("HTML 更新包缺少必要页面资源。")
            Files.move(stage.toPath(), destination.toPath(), StandardCopyOption.ATOMIC_MOVE)
            // 保留活动版、正在试运行的版本和新下载版。旧资源不会混入新页面。
            val active = activeWeb()?.let(::webDir)
            val trial = prefs.getString("webTrial", null)
            root.listFiles()?.filter { it.isDirectory && it.name.startsWith("web-") && it != active && it != destination &&
                (trial == null || !it.name.endsWith(trial)) }?.forEach { it.deleteRecursively() }
        } finally { stage.deleteRecursively() }
    }

    private fun verifyCached(file: File, asset: Artifact) {
        if (file.length() != asset.size.toLong()) throw UpdateFailure("已下载文件大小无效，请重新下载。")
        val digest = MessageDigest.getInstance("SHA-256")
        file.inputStream().use { stream ->
            val buffer = ByteArray(32768)
            while (true) {
                val count = stream.read(buffer)
                if (count < 0) break
                digest.update(buffer, 0, count)
            }
        }
        if (hex(digest.digest()) != asset.hash) throw UpdateFailure("已下载文件校验失败，请重新下载。")
    }

    private fun replace(part: File, file: File) {
        Files.move(part.toPath(), file.toPath(), StandardCopyOption.ATOMIC_MOVE, StandardCopyOption.REPLACE_EXISTING)
    }

    private fun InputStream.readBounded(limit: Int, deadline: Long = Long.MAX_VALUE): ByteArray {
        val output = ByteArrayOutputStream()
        val buffer = ByteArray(8192)
        while (true) {
            if (SystemClock.elapsedRealtime() > deadline) throw UpdateFailure("读取更新数据超时。")
            val count = read(buffer)
            if (count < 0) return output.toByteArray()
            if (count > limit - output.size()) throw UpdateFailure("更新数据超过大小限制。")
            output.write(buffer, 0, count)
        }
    }

    private fun InputStream.readBoundedPrefix(limit: Int): ByteArray {
        val buffer = ByteArray(limit)
        var position = 0
        while (position < limit) {
            val count = read(buffer, position, limit - position)
            if (count < 0) break
            position += count
        }
        return buffer.copyOf(position)
    }

    private fun sha256(bytes: ByteArray) = hex(MessageDigest.getInstance("SHA-256").digest(bytes))
    private fun hex(bytes: ByteArray) = bytes.joinToString("") { "%02x".format(it) }

    companion object {
        internal val APK_FILENAME = Regex("apk-[a-f0-9]{64}\\.apk")
        private val APP_DESC_MAGIC = byteArrayOf(0x32, 0x54, 0xcd.toByte(), 0xab.toByte())
        private val P256_ORDER = java.math.BigInteger("ffffffff00000000ffffffffffffffffbce6faada7179e84f3b9cac2fc632551", 16)
        private const val PRODUCT = "thermocontrol-rev-i"
        private const val DOWNLOAD_LIMIT_MS = 180000L
        private val KINDS = listOf("apk", "html", "firmware")
        private val FILE_NAME = Regex("[A-Za-z0-9._-]{1,128}")
        private val VERSION_LABEL = Regex("[A-Za-z0-9._+-]{1,40}")
        private val HASH = Regex("[a-f0-9]{64}")
        private val REQUIRED_WEB = listOf("index.html", "app.js", "styles.css", "curve-editor.js", "curve-editor.css",
            "pcb-scene.js", "icon.svg", "pcb-fallback.svg", "vendor/thermo-three.min.js")
        private val VERSION = Regex("(0|[1-9][0-9]{0,8})\\.(0|[1-9][0-9]{0,8})\\.(0|[1-9][0-9]{0,8})")
        private fun versionParts(text: String): List<Int>? = VERSION.matchEntire(text)?.groupValues?.drop(1)?.map { it.toInt() }
        internal fun compareVersion(left: String, right: String): Int? {
            val a = versionParts(left) ?: return null
            val b = versionParts(right) ?: return null
            return a.indices.firstNotNullOfOrNull { a[it].compareTo(b[it]).takeIf { value -> value != 0 } } ?: 0
        }
    }
}
