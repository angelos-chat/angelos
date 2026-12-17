package tech.route.angelos.android.model

/**
 * A small JSON reader and writer for the config editor's fragments (field values, fallback rows,
 * personalities). Values are `null`, [Boolean], [Long], [Double], [String], `List<Any?>` and
 * `Map<String, Any?>`. Output sorts object keys and leaves `/` unescaped, as the Swift editor's
 * `JSONSerialization` options `[.sortedKeys, .withoutEscapingSlashes]` do.
 */
object SettingsJson {
    class ParseException(message: String) : Exception(message)

    fun parse(text: String): Any? {
        val reader = Reader(text)
        reader.skipWhitespace()
        val value = reader.readValue()
        reader.skipWhitespace()
        if (!reader.atEnd) throw ParseException("Unexpected trailing characters")
        return value
    }

    fun parseOrNull(text: String?): Any? = text?.let { runCatching { parse(it) }.getOrNull() }

    fun write(value: Any?): String = StringBuilder().also { append(it, value) }.toString()

    /** A JSON string literal for [text]. */
    fun string(text: String): String = write(text)

    private fun append(out: StringBuilder, value: Any?) {
        when (value) {
            null -> out.append("null")
            is Boolean -> out.append(value.toString())
            is Int, is Long, is Short, is Byte -> out.append(value.toString())
            is Double -> out.append(if (value % 1.0 == 0.0 && kotlin.math.abs(value) < 1e15) value.toLong().toString() else value.toString())
            is Float -> append(out, value.toDouble())
            is Number -> out.append(value.toString())
            is String -> appendString(out, value)
            is Map<*, *> -> {
                out.append('{')
                value.entries.map { it.key.toString() to it.value }.sortedBy { it.first }.forEachIndexed { i, (k, v) ->
                    if (i > 0) out.append(',')
                    appendString(out, k)
                    out.append(':')
                    append(out, v)
                }
                out.append('}')
            }
            is Iterable<*> -> {
                out.append('[')
                value.forEachIndexed { i, v ->
                    if (i > 0) out.append(',')
                    append(out, v)
                }
                out.append(']')
            }
            else -> appendString(out, value.toString())
        }
    }

    private fun appendString(out: StringBuilder, text: String) {
        out.append('"')
        for (c in text) {
            when (c) {
                '"' -> out.append("\\\"")
                '\\' -> out.append("\\\\")
                '\n' -> out.append("\\n")
                '\r' -> out.append("\\r")
                '\t' -> out.append("\\t")
                '\b' -> out.append("\\b")
                '\u000C' -> out.append("\\f")
                else -> if (c < ' ') out.append("\\u%04x".format(c.code)) else out.append(c)
            }
        }
        out.append('"')
    }

    private class Reader(private val text: String) {
        private var pos = 0
        val atEnd: Boolean get() = pos >= text.length

        fun skipWhitespace() {
            while (pos < text.length && text[pos].isWhitespace()) pos++
        }

        fun readValue(): Any? {
            skipWhitespace()
            if (atEnd) throw ParseException("Unexpected end of JSON")
            return when (val c = text[pos]) {
                '{' -> readObject()
                '[' -> readArray()
                '"' -> readString()
                't' -> literal("true", true)
                'f' -> literal("false", false)
                'n' -> literal("null", null)
                else -> if (c == '-' || c.isDigit()) readNumber() else throw ParseException("Unexpected '$c'")
            }
        }

        private fun literal(word: String, value: Any?): Any? {
            if (!text.startsWith(word, pos)) throw ParseException("Expected $word")
            pos += word.length
            return value
        }

        private fun readObject(): Map<String, Any?> {
            pos++
            val result = LinkedHashMap<String, Any?>()
            skipWhitespace()
            if (!atEnd && text[pos] == '}') {
                pos++
                return result
            }
            while (true) {
                skipWhitespace()
                if (atEnd || text[pos] != '"') throw ParseException("Expected a key")
                val key = readString()
                skipWhitespace()
                if (atEnd || text[pos] != ':') throw ParseException("Expected ':'")
                pos++
                result[key] = readValue()
                skipWhitespace()
                if (atEnd) throw ParseException("Unterminated object")
                when (text[pos++]) {
                    ',' -> continue
                    '}' -> return result
                    else -> throw ParseException("Expected ',' or '}'")
                }
            }
        }

        private fun readArray(): List<Any?> {
            pos++
            val result = ArrayList<Any?>()
            skipWhitespace()
            if (!atEnd && text[pos] == ']') {
                pos++
                return result
            }
            while (true) {
                result += readValue()
                skipWhitespace()
                if (atEnd) throw ParseException("Unterminated array")
                when (text[pos++]) {
                    ',' -> continue
                    ']' -> return result
                    else -> throw ParseException("Expected ',' or ']'")
                }
            }
        }

        private fun readString(): String {
            pos++
            val out = StringBuilder()
            while (true) {
                if (atEnd) throw ParseException("Unterminated string")
                when (val c = text[pos++]) {
                    '"' -> return out.toString()
                    '\\' -> {
                        if (atEnd) throw ParseException("Unterminated escape")
                        when (val e = text[pos++]) {
                            '"' -> out.append('"')
                            '\\' -> out.append('\\')
                            '/' -> out.append('/')
                            'b' -> out.append('\b')
                            'f' -> out.append('\u000C')
                            'n' -> out.append('\n')
                            'r' -> out.append('\r')
                            't' -> out.append('\t')
                            'u' -> {
                                if (pos + 4 > text.length) throw ParseException("Bad unicode escape")
                                out.append(text.substring(pos, pos + 4).toInt(16).toChar())
                                pos += 4
                            }
                            else -> throw ParseException("Bad escape '\\$e'")
                        }
                    }
                    else -> out.append(c)
                }
            }
        }

        private fun readNumber(): Any {
            val start = pos
            if (text[pos] == '-') pos++
            while (pos < text.length && (text[pos].isDigit() || text[pos] in ".eE+-")) pos++
            val raw = text.substring(start, pos)
            return raw.toLongOrNull() ?: raw.toDoubleOrNull() ?: throw ParseException("Bad number '$raw'")
        }
    }
}
