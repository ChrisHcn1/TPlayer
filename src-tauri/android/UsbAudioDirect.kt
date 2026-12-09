package com.tplayer

import android.app.PendingIntent
import android.content.BroadcastReceiver
import android.content.Context
import android.content.Intent
import android.content.IntentFilter
import android.hardware.usb.UsbConstants
import android.hardware.usb.UsbDevice
import android.hardware.usb.UsbManager
import android.media.AudioAttributes
import android.media.AudioDeviceInfo
import android.media.AudioManager
import android.media.AudioMixerAttributes
import android.media.AudioTrack
import android.os.Build
import android.util.Log

/**
 * USB DAC 独占 (Android) — 格式匹配直通 + Android 14 BIT_PERFECT。
 *
 * 走系统 AIDL Audio HAL 提供的 BIT_PERFECT 直通路径（Salt Player / AIMP 同方案），
 * 不实现用户态 UAC Host（需要自行写 UAC 2.0 协议栈，成本过高）。
 *
 * 三层降级策略（每层不支持就静默跳过，不影响正常 AudioTrack 共享模式）：
 *   Layer 1 (全 Android)  : 查询 DAC 格式能力 → Rust 引擎对齐输出参数 → 系统自动 BIT_PERFECT
 *   Layer 2 (API 34+)      : setPreferredMixerAttributes 强制 BIT_PERFECT 标记
 *   Layer 3 (永远兜底)      : 任一层失败 → AudioTrack 正常共享模式，播放不受影响
 */
class UsbAudioDirect(private val context: Context) {

    companion object {
        private const val TAG = "TPlayerUsbDirect"
        private const val ACTION_USB_PERMISSION = "com.tplayer.USB_PERMISSION"

        /** 直通状态常量（供前端 JS Bridge 读取） */
        const val BIT_PERFECT_UNKNOWN = -1
        const val BIT_PERFECT_UNSUPPORTED = 0
        const val BIT_PERFECT_PENDING = 1
        const val BIT_PERFECT_FORMAT_MATCH_ONLY = 2
        const val BIT_PERFECT_ACTIVE = 3
    }

    private val usbManager: UsbManager? =
        context.getSystemService(Context.USB_SERVICE) as? UsbManager
    private val audioManager: AudioManager? =
        context.getSystemService(Context.AUDIO_SERVICE) as? AudioManager

    private var permissionReceiver: BroadcastReceiver? = null
    private var currentDac: UsbDevice? = null

    @Volatile var lastBitPerfectStatus: Int = BIT_PERFECT_UNKNOWN
        private set
    @Volatile var lastDacInfo: String = ""
        private set

    /**
     * 尝试枚举 + 配置 USB DAC BIT_PERFECT 直通。
     *
     * 降级链：
     *   usbManager/audioManager == null  → skip
     *   无 USB 音频设备                  → skip
     *   API < 30                        → skip（旧车机 9/10）
     *   API 30-33                       → 查询 DAC 格式 + 返回 FORMAT_MATCH_ONLY
     *   API >= 34 + 权限已授予           → configureBitPerfect()
     *   权限未授予                       → requestPermission() + PENDING
     */
    fun refresh(): Int {
        if (usbManager == null || audioManager == null) return skip("services unavailable")
        val dac = findUsbAudioDevice() ?: return skip("no usb audio device")
        currentDac = dac
        lastDacInfo = "${dac.productName ?: "Unknown DAC"} (${dac.vendorId.toString(16)}:${dac.productId.toString(16)})"

        if (Build.VERSION.SDK_INT < 30) return skip("api ${Build.VERSION.SDK_INT} < 30")
        if (!usbManager.hasPermission(dac)) {
            requestPermission(dac); return BIT_PERFECT_PENDING
        }
        return configureBitPerfect(dac)
    }

    private fun configureBitPerfect(dac: UsbDevice): Int {
        val am = audioManager ?: return skip("audioManager null")

        // 先查 AudioDeviceInfo —— Rust 引擎需要知道 DAC 支持什么格式
        val deviceInfo = findAudioDeviceInfo()
        if (deviceInfo != null) {
            val sr = deviceInfo.sampleRates
            val cm = deviceInfo.channelMasks
            val enc = deviceInfo.encodings
            Log.i(TAG, "DAC native: sampleRates=${sr?.toList()} channels=${cm?.toList()} encodings=${enc?.toList()}")
        }

        // API 34+ (Android 14)：显式 BIT_PERFECT mixer attributes
        if (Build.VERSION.SDK_INT >= 34 && deviceInfo != null) {
            runCatching {
                val attrsList = am.getSupportedMixerAttributes(deviceInfo)
                if (attrsList.isNotEmpty()) {
                    // 挑最高规格：192kHz → 96kHz → 44.1kHz → 第一个可用
                    val preferred = attrsList.firstOrNull { it.format.sampleRate == 192000 }
                        ?: attrsList.firstOrNull { it.format.sampleRate == 96000 }
                        ?: attrsList.firstOrNull { it.format.sampleRate == 44100 }
                        ?: attrsList.first()
                    if (preferred != null) {
                        val trackAttrs = AudioAttributes.Builder()
                            .setUsage(AudioAttributes.USAGE_MEDIA)
                            .setContentType(AudioAttributes.CONTENT_TYPE_MUSIC)
                            .build()
                        am.setPreferredMixerAttributes(trackAttrs, deviceInfo, preferred)
                        Log.i(TAG, "BIT_PERFECT set: ${preferred.format.sampleRate}Hz enc=${preferred.format.encoding}")
                        lastBitPerfectStatus = BIT_PERFECT_ACTIVE
                        return BIT_PERFECT_ACTIVE
                    }
                }
            }.onFailure { Log.w(TAG, "setPreferredMixerAttributes failed", it) }
        }

        // API 30-33 或 BIT_PERFECT 未设置成功 → 格式匹配直通
        if (deviceInfo != null) {
            lastBitPerfectStatus = BIT_PERFECT_FORMAT_MATCH_ONLY
            return BIT_PERFECT_FORMAT_MATCH_ONLY
        }
        return skip("configure failed")
    }

    private fun findUsbAudioDevice(): UsbDevice? {
        return usbManager?.deviceList?.values?.firstOrNull { d ->
            val name = d.productName
            d.deviceClass == UsbConstants.USB_CLASS_AUDIO ||
                (name != null && (
                    name.contains("DAC", ignoreCase = true) ||
                    name.contains("USB Audio", ignoreCase = true)
                ))
        }
    }

    private fun findAudioDeviceInfo(): AudioDeviceInfo? {
        val am = audioManager ?: return null
        val devices = am.getDevices(AudioManager.GET_DEVICES_OUTPUTS)
        return devices.firstOrNull { it.type == AudioDeviceInfo.TYPE_USB_DEVICE ||
            it.type == AudioDeviceInfo.TYPE_USB_HEADSET }
    }

    private fun requestPermission(dac: UsbDevice) {
        val intent = PendingIntent.getBroadcast(
            context, 0, Intent(ACTION_USB_PERMISSION),
            PendingIntent.FLAG_IMMUTABLE or PendingIntent.FLAG_UPDATE_CURRENT,
        )
        usbManager?.requestPermission(dac, intent)
        registerPermissionReceiver()
    }

    private fun registerPermissionReceiver() {
        if (permissionReceiver != null) return
        permissionReceiver = object : BroadcastReceiver() {
            override fun onReceive(ctx: Context, intent: Intent) {
                if (intent.action == ACTION_USB_PERMISSION) {
                    val granted = intent.getBooleanExtra(UsbManager.EXTRA_PERMISSION_GRANTED, false)
                    val dac = intent.getParcelableExtra<UsbDevice>(UsbManager.EXTRA_DEVICE)
                    Log.i(TAG, "USB permission granted=$granted")
                    runCatching { ctx.unregisterReceiver(this) }
                    permissionReceiver = null
                    if (granted && dac != null) configureBitPerfect(dac)
                }
            }
        }
        context.registerReceiver(permissionReceiver, IntentFilter(ACTION_USB_PERMISSION))
    }

    private fun skip(reason: String): Int {
        Log.d(TAG, "skip: $reason")
        lastBitPerfectStatus = BIT_PERFECT_UNSUPPORTED
        return BIT_PERFECT_UNSUPPORTED
    }

    fun release() {
        runCatching { permissionReceiver?.let { context.unregisterReceiver(it) } }
        permissionReceiver = null
    }

    /** 前端 JS Bridge 查询当前直通状态 */
    fun statusJson(): String = """{"bitPerfect":$lastBitPerfectStatus,"apiSdk":${Build.VERSION.SDK_INT},"dacInfo":"${lastDacInfo.replace("\"", "\\\"")}"}"""
}
