package com.thermocontrol.mobile

import org.json.JSONArray
import org.json.JSONObject

/** 校验从 WebView 接收的温控命令和本地方案，不能让曲线写入夹带其他配置。 */
internal object ThermalBridgePayloads {
    const val HISTORY_MAX_BYTES = 3_072
    const val CONFIG_MAX_BYTES = 4_096
    const val SCHEMES_MAX_BYTES = 40 * 1_024
    const val SCHEME_NAME_MAX_CHARS = 48
    private const val EXPORT_MAX_BYTES = 64 * 1_024
    private val outputIds = listOf("fan_a", "fan_b", "pump")
    private val schemeFields = setOf("name", "groups")
    private val groupFields = setOf("id", "outputs", "curve")

    fun historyRequest(output: String?): ByteArray? {
        val index = outputIds.indexOf(output)
        return if (index < 0) null else byteArrayOf(0x03, index.toByte())
    }

    fun curvesCommand(groups: JSONArray?): JSONObject? =
        groups?.takeIf(::validGroups)?.let {
            JSONObject().put("schemaVersion", 1).put("op", "curves.replace").put("groups", it)
        }

    fun fanCommand(payload: JSONObject): JSONObject? {
        val mode = payload.opt("mode") as? String
        val op = when (mode) {
            "self_test" -> "fan.selfTest"
            "full_speed" -> "fan.fullSpeed"
            "stop" -> "fan.stop"
            else -> return null
        }
        val command = JSONObject().put("schemaVersion", 1).put("op", op)
        // 固件同时只允许一路临时控制；停止命令禁止出现 output，包括显式 null。
        if (mode == "stop") return command.takeUnless { payload.has("output") }
        val output = payload.opt("output") as? String
        return if (output == "fan_a" || output == "fan_b") command.put("output", output) else null
    }

    fun exportText(value: Any?): String? = (value as? String)?.takeIf {
        it.isNotBlank() && it.length <= EXPORT_MAX_BYTES && it.toByteArray(Charsets.UTF_8).size <= EXPORT_MAX_BYTES
    }

    fun encodeSchemes(schemes: JSONArray?): String? {
        if (schemes == null || schemes.length() > 8) return null
        for (index in 0 until schemes.length()) {
            val scheme = schemes.optJSONObject(index) ?: return null
            if (scheme.keys().asSequence().toSet() != schemeFields) return null
            val name = scheme.opt("name") as? String ?: return null
            if (name.isBlank() || name.length > SCHEME_NAME_MAX_CHARS || name.any { it <= '\u001f' || it == '\u007f' }) return null
            if (!validGroups(scheme.optJSONArray("groups") ?: return null)) return null
        }
        return schemes.toString().takeIf { it.toByteArray(Charsets.UTF_8).size <= SCHEMES_MAX_BYTES }
    }

    private fun validGroups(groups: JSONArray): Boolean {
        if (groups.length() !in 1..outputIds.size) return false
        val ids = mutableSetOf<String>()
        val owners = mutableSetOf<String>()
        for (index in 0 until groups.length()) {
            val group = groups.optJSONObject(index) ?: return false
            if (group.keys().asSequence().toSet() != groupFields) return false
            val id = group.opt("id") as? String ?: return false
            if (id.isEmpty() || id.length > CONFIG_MAX_BYTES || !ids.add(id)) return false
            val outputs = group.optJSONArray("outputs") ?: return false
            if (outputs.length() !in 1..outputIds.size) return false
            for (port in 0 until outputs.length()) {
                val output = outputs.opt(port) as? String ?: return false
                if (output !in outputIds || !owners.add(output)) return false
            }
            val curve = group.optJSONArray("curve") ?: return false
            if (curve.length() !in 2..16) return false
            var previous = Float.NEGATIVE_INFINITY
            for (pointIndex in 0 until curve.length()) {
                val point = curve.optJSONArray(pointIndex) ?: return false
                if (point.length() != 2) return false
                val temperature = (point.opt(0) as? Number)?.toDouble() ?: return false
                val duty = (point.opt(1) as? Number)?.toDouble() ?: return false
                if (!temperature.isFinite() || temperature !in 0.0..90.0 ||
                    !duty.isFinite() || duty !in 0.0..100.0) return false
                // 固件按 f32 比较，两个不同的 JSON 数字可能舍入到同一温度。
                val deviceTemperature = temperature.toFloat()
                if (deviceTemperature <= previous) return false
                previous = deviceTemperature
            }
        }
        return groups.toString().toByteArray(Charsets.UTF_8).size <= CONFIG_MAX_BYTES
    }
}
