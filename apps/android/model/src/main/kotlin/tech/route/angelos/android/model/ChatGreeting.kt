package tech.route.angelos.android.model

/**
 * The empty chat's greeting (approved `mono-*-empty`, README §2 Scroll, empty, loading): "Good
 * evening," and the owner's name. The part of the day is the reader's local hour.
 */
enum class DayPart {
    Morning, Afternoon, Evening;

    companion object {
        /** 05–11 morning, 12–17 afternoon, otherwise evening. */
        fun of(hour: Int): DayPart = when (hour) {
            in 5..11 -> Morning
            in 12..17 -> Afternoon
            else -> Evening
        }
    }
}

/** The name the app stores until the owner gives one; a greeting leaves it out. */
const val DEFAULT_OPERATOR_NAME = "Operator"

/** The owner's name for [ref]'s gateway (its operator name), or null while it is unset or the default. */
fun ChatController.greetingName(ref: SessionRef): String? =
    gateways().firstOrNull { it.id == ref.gatewayId }?.operatorName?.trim()
        ?.takeUnless { it.isEmpty() || it.equals(DEFAULT_OPERATOR_NAME, ignoreCase = true) }
