package com.thermocontrol.mobile

import org.json.JSONArray
import org.json.JSONObject

// 与 ThermalBridgePayloads.kt 一同用 Kotlin/JVM 编译，并提供实际的 org.json（非 SDK stub）。
fun main() {
    checkHistoryRequests()
    checkCurveCommands()
    checkFanCommands()
    checkSchemes()
    checkExportText()
    println("5 组 Android 温控桥接校验通过。")
}

private fun checkHistoryRequests() {
    for ((index, output) in listOf("fan_a", "fan_b", "pump").withIndex()) {
        check(ThermalBridgePayloads.historyRequest(output)!!.contentEquals(byteArrayOf(0x03, index.toByte())))
    }
    check(ThermalBridgePayloads.historyRequest(null) == null)
    check(ThermalBridgePayloads.historyRequest("fan_c") == null)
    check(ThermalBridgePayloads.HISTORY_MAX_BYTES == 3_072)
}

private fun checkCurveCommands() {
    val groups = JSONArray().put(group())
    val command = checkNotNull(ThermalBridgePayloads.curvesCommand(groups))
    check(command.keys().asSequence().toSet() == setOf("schemaVersion", "op", "groups"))
    check(command.optInt("schemaVersion") == 1 && command.optString("op") == "curves.replace")
    check(command.optJSONArray("groups").toString() == groups.toString())
    check(ThermalBridgePayloads.curvesCommand(JSONArray()) == null)
    check(ThermalBridgePayloads.curvesCommand(JSONArray().put(group().put("tachOutput", "fan_a"))) == null)
    check(ThermalBridgePayloads.curvesCommand(groups.put(group(output = "pump"))) == null) // 重复 ID
    check(ThermalBridgePayloads.curvesCommand(JSONArray().put(group()).put(group(id = "other"))) == null)
    for (curve in listOf(
        "[[0,0]]", "[[0,0],[90,101]]", "[[0,0],[91,100]]", "[[30,0],[29,100]]",
        "[[30,0],[30.00000001,100]]", """[[0,0],[90,"100"]]""", "[[0,null],[90,100]]",
        "[[0,0],[90,100,1]]"
    )) {
        check(ThermalBridgePayloads.curvesCommand(JSONArray().put(group(curve = curve))) == null) { curve }
    }
}

private fun checkFanCommands() {
    fun command(mode: String, output: String? = null): JSONObject? =
        ThermalBridgePayloads.fanCommand(JSONObject().put("mode", mode).put("output", output))
    val selfTest = checkNotNull(command("self_test", "fan_a"))
    check(selfTest.optInt("schemaVersion") == 1)
    check(selfTest.optString("op") == "fan.selfTest" && selfTest.optString("output") == "fan_a")
    val fullSpeed = checkNotNull(command("full_speed", "fan_b"))
    check(fullSpeed.optString("op") == "fan.fullSpeed" && fullSpeed.optString("output") == "fan_b")
    val stop = checkNotNull(command("stop"))
    check(stop.optString("op") == "fan.stop" && !stop.has("output"))
    for (output in listOf("fan_a", "fan_b", "pump", "", 0, JSONObject.NULL)) {
        check(ThermalBridgePayloads.fanCommand(JSONObject().put("mode", "stop").put("output", output)) == null)
    }
    check(command("full_speed") == null && command("full_speed", "pump") == null)
    check(command("self_test", "pump") == null && command("other", "fan_a") == null)
}

private fun checkSchemes() {
    fun scheme(name: String = "工作方案", group: JSONObject = group()): JSONObject =
        JSONObject().put("name", name).put("groups", JSONArray().put(group))
    val eight = JSONArray()
    repeat(8) { eight.put(scheme("方案 $it")) }
    check(ThermalBridgePayloads.encodeSchemes(JSONArray()) == "[]")
    check(ThermalBridgePayloads.encodeSchemes(eight) == eight.toString())
    check(ThermalBridgePayloads.encodeSchemes(eight.put(scheme())) == null)
    check(ThermalBridgePayloads.encodeSchemes(JSONArray().put(scheme("a".repeat(48)))) != null)
    for (invalid in listOf(scheme(" "), scheme("a".repeat(49)), scheme("a\nb"),
        scheme().put("pwm", 25_000), scheme(group = group(id = "长".repeat(1_400))))) {
        check(ThermalBridgePayloads.encodeSchemes(JSONArray().put(invalid)) == null)
    }
}

private fun checkExportText() {
    val report = "{\"sample\":\"风扇\"}"
    check(ThermalBridgePayloads.exportText(report) == report)
    check(ThermalBridgePayloads.exportText(JSONObject()) == null)
    check(ThermalBridgePayloads.exportText(" ") == null)
    check(ThermalBridgePayloads.exportText("a".repeat(65_536)) != null)
    check(ThermalBridgePayloads.exportText("a".repeat(65_537)) == null)
    check(ThermalBridgePayloads.exportText("温".repeat(21_846)) == null)
}

private fun group(id: String = "test", output: String = "fan_a", curve: String = "[[0,0],[90,100]]"): JSONObject =
    JSONObject().put("id", id).put("outputs", JSONArray().put(output)).put("curve", JSONArray(curve))
