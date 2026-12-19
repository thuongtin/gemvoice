package com.thuongtin.gemvoice.link

import kotlinx.serialization.json.Json
import kotlinx.serialization.json.JsonObject
import kotlinx.serialization.json.JsonPrimitive
import kotlinx.serialization.json.booleanOrNull
import kotlinx.serialization.json.buildJsonObject
import kotlinx.serialization.json.contentOrNull
import kotlinx.serialization.json.intOrNull
import kotlinx.serialization.json.jsonObject
import kotlinx.serialization.json.put

/**
 * The phone link's wire format, mirroring `ext/gemvoice-core/src/phones/protocol.rs`:
 * JSON text messages tagged by `type` and binary PCM16 little-endian mono 16 kHz audio.
 */
object Protocol {
    const val API_VERSION = 1
    const val PAIR_PATH = "/v1/pair"
    const val LINK_PATH = "/v1/link"
    const val SAMPLE_RATE = 16_000

    /** 100 ms of audio per binary message. */
    const val FRAME_BYTES = 3_200

    val START = message("start")
    val STOP = message("stop")
    val CANCEL = message("cancel")
    val PING = message("ping")

    fun pair(code: String, name: String): String = buildJsonObject {
        put("type", "pair")
        put("code", code)
        put("name", name)
    }.toString()

    private fun message(type: String): String = buildJsonObject { put("type", type) }.toString()
}

/** What the Mac sends. */
sealed interface ServerMessage {
    data class Paired(val token: String, val id: String, val mac: String) : ServerMessage
    data class Hello(val mac: String, val mode: String, val apiVersion: Int) : ServerMessage

    /** A dictation's phase (`recording`, `transcribing`, `pasting`) and its Live words so far. */
    data class State(val phase: String, val live: Boolean, val text: String, val message: String?) : ServerMessage

    /** A dictation ended; `text` is what was pasted on the Mac (empty when nothing was heard). */
    data class Result(val text: String, val message: String?, val ok: Boolean) : ServerMessage
    data class Error(val code: String) : ServerMessage
    data object Pong : ServerMessage

    companion object {
        private val json = Json { ignoreUnknownKeys = true }

        /** `null` for anything that is not a known message. */
        fun parse(text: String): ServerMessage? {
            val obj = runCatching { json.parseToJsonElement(text).jsonObject }.getOrNull() ?: return null
            return when (obj.string("type")) {
                "paired" -> Paired(obj.string("token") ?: return null, obj.string("id") ?: return null, obj.string("mac").orEmpty())
                "hello" -> Hello(obj.string("mac").orEmpty(), obj.string("mode").orEmpty(), obj.int("apiVersion") ?: return null)
                "state" -> State(obj.string("phase") ?: return null, obj.bool("live") ?: false, obj.string("text").orEmpty(), obj.string("message"))
                "result" -> Result(obj.string("text").orEmpty(), obj.string("message"), obj.bool("ok") ?: false)
                "error" -> Error(obj.string("code") ?: return null)
                "pong" -> Pong
                else -> null
            }
        }

        private fun JsonObject.string(key: String): String? = (get(key) as? JsonPrimitive)?.takeIf { it.isString }?.contentOrNull
        private fun JsonObject.int(key: String): Int? = (get(key) as? JsonPrimitive)?.intOrNull
        private fun JsonObject.bool(key: String): Boolean? = (get(key) as? JsonPrimitive)?.booleanOrNull
    }
}
