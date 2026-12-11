package com.thermocontrol.mobile

/** 单次 BLE OTA。write 的回调只在收到 ACK 或确定失败时触发。 */
internal class BleOtaTransfer(
    private val image: ByteArray,
    private val frameLimit: () -> Int,
    private val write: (ByteArray, (String?) -> Unit) -> Unit,
    private val progress: (String, Int) -> Unit,
    private val complete: (error: String?, closeLink: Boolean) -> Unit
) {
    private var acknowledged = 0
    private var reportedPercent = 0

    fun start() {
        val begin = byteArrayOf(
            0x01, image.size.toByte(), (image.size ushr 8).toByte(),
            (image.size ushr 16).toByte(), (image.size ushr 24).toByte()
        )
        write(begin) { error ->
            if (error != null) fail("无法开始蓝牙升级", error)
            else {
                progress("uploading", 0)
                sendNext()
            }
        }
    }

    private fun sendNext() {
        if (acknowledged == image.size) {
            progress("verifying", acknowledged)
            write(byteArrayOf(0x03)) { error ->
                if (error != null) fail("未收到提交确认，请重连核对固件版本", error)
                else {
                    progress("uploaded", acknowledged)
                    complete(null, false)
                }
            }
            return
        }

        val count = minOf(frameLimit() - 1, image.size - acknowledged)
        val frame = ByteArray(count + 1)
        frame[0] = 0x02
        image.copyInto(frame, 1, acknowledged, acknowledged + count)
        write(frame) { error ->
            if (error != null) {
                fail("固件数据未获确认（已确认 $acknowledged/${image.size} 字节）", error)
            } else {
                acknowledged += count
                // 只按固件确认的字节计进度；限制频率，避免淹没 WebView 消息队列。
                val percent = acknowledged * 100 / image.size
                if (percent > reportedPercent && acknowledged < image.size) {
                    reportedPercent = percent
                    progress("uploading", acknowledged)
                }
                sendNext()
            }
        }
    }

    private fun fail(stage: String, error: String) {
        val message = "$stage：$error"
        progress("failed", acknowledged)
        // 写入层只允许原连接发中止帧；中止也无法确认时以断线清理设备会话。
        write(byteArrayOf(0x04)) { abortError -> complete(message, abortError != null) }
    }

    companion object {
        const val DEFAULT_ATT_MTU = 23
        fun maxFrameSize(attMtu: Int): Int = minOf(244, attMtu - 3)
    }
}
