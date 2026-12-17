package tech.route.angelos.android.ui

import androidx.compose.foundation.BorderStroke
import androidx.compose.foundation.Canvas
import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.verticalScroll
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.outlined.Info
import androidx.compose.material3.Button
import androidx.compose.material3.ButtonDefaults
import androidx.compose.material3.Icon
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.runtime.remember
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.Path
import androidx.compose.ui.graphics.StrokeCap
import androidx.compose.ui.graphics.StrokeJoin
import androidx.compose.ui.graphics.drawscope.Stroke
import androidx.compose.ui.platform.LocalUriHandler
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextDecoration
import androidx.compose.ui.unit.dp
import tech.route.angelos.android.R
import tech.route.angelos.android.core.ModelNoticeItem
import tech.route.angelos.android.core.compactTokens
import tech.route.angelos.android.core.contextCacheConfigKey
import tech.route.angelos.android.core.modelSwitchNotice
import tech.route.angelos.android.designsystem.AngelosDialog
import tech.route.angelos.android.designsystem.AngelosTheme

/**
 * Shared Grok Mono confirmation dialog for gateway model-switch notices.
 */
@Composable
internal fun ModelSwitchNoticeDialog(
    message: String,
    targetModel: String,
    onDismiss: () -> Unit,
    onConfirm: () -> Unit,
    modifier: Modifier = Modifier,
) {
    val notice = remember(message, targetModel) { modelSwitchNotice(message, targetModel) }
    val colors = AngelosTheme.colors
    val uriHandler = LocalUriHandler.current
    val title = notice.targetModel?.takeIf { it.isNotEmpty() }?.let { model ->
        stringResource(R.string.model_switch_title_named, model)
    } ?: stringResource(R.string.model_switch_title_generic)

    AngelosDialog(onDismissRequest = onDismiss) {
        Surface(
            modifier = modifier
                .fillMaxWidth()
                .padding(horizontal = 8.dp),
            shape = RoundedCornerShape(16.dp),
            color = colors.surface,
            border = BorderStroke(1.dp, colors.border),
        ) {
            Column(
                modifier = Modifier
                    .verticalScroll(rememberScrollState())
                    .padding(20.dp),
                verticalArrangement = Arrangement.spacedBy(16.dp),
            ) {
                Text(
                    text = title,
                    style = MaterialTheme.typography.titleMedium,
                    fontWeight = FontWeight.SemiBold,
                    color = colors.text,
                )

                notice.items.forEach { item ->
                    ModelNoticeRow(
                        item = item,
                        onOpenLink = { url -> uriHandler.openUri(url) },
                    )
                }

                Row(
                    modifier = Modifier.fillMaxWidth(),
                    horizontalArrangement = Arrangement.spacedBy(8.dp, Alignment.End),
                ) {
                    TextButton(onClick = onDismiss) {
                        Text(
                            text = stringResource(R.string.chat_cancel),
                            color = colors.text,
                        )
                    }
                    Button(
                        onClick = onConfirm,
                        colors = ButtonDefaults.buttonColors(
                            containerColor = colors.accent,
                            contentColor = colors.onAccent,
                        ),
                    ) {
                        Text(stringResource(R.string.model_switch_confirm))
                    }
                }
            }
        }
    }
}

private data class FormattedNoticeRow(
    val headline: String?,
    val body: String,
    val footnote: String?,
    val link: String?,
)

@Composable
private fun formatNoticeItem(item: ModelNoticeItem): FormattedNoticeRow = when (item) {
    is ModelNoticeItem.ContextCache -> {
        val baseBody = item.tokens?.let { count ->
            stringResource(R.string.model_switch_context_body_tokens, compactTokens(count))
        } ?: stringResource(R.string.model_switch_context_body_generic)
        val body = item.extra?.takeIf { it.isNotEmpty() }?.let { "$baseBody $it" } ?: baseBody
        val footnote = item.threshold?.let { limit ->
            stringResource(
                R.string.model_switch_context_footnote,
                compactTokens(limit),
                contextCacheConfigKey(),
            )
        }
        FormattedNoticeRow(
            headline = stringResource(R.string.model_switch_context_headline),
            body = body,
            footnote = footnote,
            link = item.link,
        )
    }

    is ModelNoticeItem.Cost -> {
        val modelName = item.model?.takeIf { it.isNotEmpty() }
            ?: stringResource(R.string.model_switch_cost_model_fallback)
        val input = item.inputPrice ?: stringResource(R.string.model_switch_cost_unknown_price)
        val output = item.outputPrice ?: stringResource(R.string.model_switch_cost_unknown_price)
        val baseBody = stringResource(R.string.model_switch_cost_body, modelName, input, output)
        val withSuggestion = item.suggestion?.takeIf { it.isNotEmpty() }?.let { suggested ->
            "$baseBody ${stringResource(R.string.model_switch_cost_suggestion, suggested)}"
        } ?: baseBody
        val body = item.extra?.takeIf { it.isNotEmpty() }?.let { "$withSuggestion $it" }
            ?: withSuggestion
        val baseFootnote = stringResource(
            R.string.model_switch_cost_footnote,
            item.inputLimit,
            item.outputLimit,
        )
        val footnote = item.source?.takeIf { it.isNotEmpty() }?.let { src ->
            "$baseFootnote ${stringResource(R.string.model_switch_cost_footnote_source, src)}"
        } ?: baseFootnote
        FormattedNoticeRow(
            headline = stringResource(R.string.model_switch_cost_headline),
            body = body,
            footnote = footnote,
            link = item.link,
        )
    }

    is ModelNoticeItem.DataTraining -> FormattedNoticeRow(
        headline = stringResource(R.string.model_switch_data_training_headline),
        body = item.text,
        footnote = null,
        link = item.link,
    )

    is ModelNoticeItem.Other -> FormattedNoticeRow(
        headline = null,
        body = item.text,
        footnote = null,
        link = item.link,
    )
}

@Composable
private fun ModelNoticeRow(
    item: ModelNoticeItem,
    onOpenLink: (String) -> Unit,
) {
    val colors = AngelosTheme.colors
    val formatted = formatNoticeItem(item)
    Row(
        horizontalArrangement = Arrangement.spacedBy(12.dp),
        verticalAlignment = Alignment.Top,
    ) {
        NoticeItemGlyph(item = item)
        Column(
            modifier = Modifier.weight(1f),
            verticalArrangement = Arrangement.spacedBy(4.dp),
        ) {
            formatted.headline?.takeIf { it.isNotEmpty() }?.let { headline ->
                Text(
                    text = headline,
                    style = MaterialTheme.typography.titleSmall,
                    fontWeight = FontWeight.Medium,
                    color = colors.text,
                )
            }
            if (formatted.body.isNotEmpty()) {
                Text(
                    text = formatted.body,
                    style = MaterialTheme.typography.bodyMedium,
                    color = colors.text,
                )
            }
            formatted.footnote?.let { footnote ->
                Text(
                    text = footnote,
                    style = MaterialTheme.typography.bodySmall,
                    color = colors.faint,
                )
            }
            formatted.link?.let { url ->
                Text(
                    text = url,
                    style = MaterialTheme.typography.bodySmall.copy(
                        textDecoration = TextDecoration.Underline,
                    ),
                    color = colors.text,
                    modifier = Modifier.clickable { onOpenLink(url) },
                )
            }
        }
    }
}

@Composable
private fun NoticeItemGlyph(item: ModelNoticeItem) {
    val colors = AngelosTheme.colors
    Box(
        modifier = Modifier
            .size(28.dp)
            .clip(CircleShape)
            .background(colors.surfaceAlt),
        contentAlignment = Alignment.Center,
    ) {
        when (item) {
            is ModelNoticeItem.ContextCache -> LayersGlyph(tint = colors.muted)
            is ModelNoticeItem.Cost -> Text(
                text = "$",
                style = MaterialTheme.typography.labelMedium,
                fontWeight = FontWeight.Medium,
                color = colors.muted,
            )
            is ModelNoticeItem.DataTraining -> EyeGlyph(tint = colors.muted)
            is ModelNoticeItem.Other -> Icon(
                imageVector = Icons.Outlined.Info,
                contentDescription = null,
                tint = colors.muted,
                modifier = Modifier.size(16.dp),
            )
        }
    }
}

@Composable
private fun LayersGlyph(tint: Color) {
    Canvas(modifier = Modifier.size(14.dp)) {
        val w = size.width
        val h = size.height
        val stroke = Stroke(width = 1.4.dp.toPx(), cap = StrokeCap.Round, join = StrokeJoin.Round)
        val top = Path().apply {
            moveTo(w * 0.5f, h * 0.14f)
            lineTo(w * 0.88f, h * 0.34f)
            lineTo(w * 0.5f, h * 0.54f)
            lineTo(w * 0.12f, h * 0.34f)
            close()
        }
        val mid = Path().apply {
            moveTo(w * 0.12f, h * 0.54f)
            lineTo(w * 0.5f, h * 0.74f)
            lineTo(w * 0.88f, h * 0.54f)
        }
        val bottom = Path().apply {
            moveTo(w * 0.12f, h * 0.72f)
            lineTo(w * 0.5f, h * 0.92f)
            lineTo(w * 0.88f, h * 0.72f)
        }
        drawPath(top, color = tint, style = stroke)
        drawPath(mid, color = tint, style = stroke)
        drawPath(bottom, color = tint, style = stroke)
    }
}

@Composable
private fun EyeGlyph(tint: Color) {
    Canvas(modifier = Modifier.size(14.dp)) {
        val w = size.width
        val h = size.height
        val stroke = Stroke(width = 1.4.dp.toPx(), cap = StrokeCap.Round, join = StrokeJoin.Round)
        val outline = Path().apply {
            moveTo(w * 0.08f, h * 0.5f)
            quadraticTo(w * 0.5f, h * 0.12f, w * 0.92f, h * 0.5f)
            quadraticTo(w * 0.5f, h * 0.88f, w * 0.08f, h * 0.5f)
            close()
        }
        drawPath(outline, color = tint, style = stroke)
        drawCircle(
            color = tint,
            radius = w * 0.13f,
            center = Offset(w * 0.5f, h * 0.5f),
        )
    }
}
