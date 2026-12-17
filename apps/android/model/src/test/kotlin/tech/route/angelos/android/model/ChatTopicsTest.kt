package tech.route.angelos.android.model

import tech.route.angelos.android.core.MessagingTopic
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Test

class ChatTopicsTest {
    private val topic = MessagingTopic("42", "Topic #42", false, "-1002", "default", emptyList())

    @Test
    fun aTelegramForumTopicWithAChatIdCanBeRenamedAndStartsFromItsOwnNameOnly() {
        assertEquals(TopicTarget("g1", "default", "-1002", "42", ""), topic.renameTarget("g1", "telegram"))
        assertEquals(TopicTarget("g1", "default", "-1002", "42", ""), topic.renameTarget("g1", " Telegram "))
        assertEquals(
            TopicTarget("g1", "default", "-1002", "42", "Support"),
            topic.copy(title = "Support", named = true).renameTarget("g1", "telegram"),
        )
    }

    @Test
    fun otherPlatformsAndTopicsWithoutAnAddressCannotBeRenamed() {
        assertNull(topic.renameTarget("g1", "discord"))
        assertNull(topic.renameTarget("g1", ""))
        assertNull(topic.copy(chatId = null).renameTarget("g1", "telegram"))
        assertNull(topic.copy(chatId = "  ").renameTarget("g1", "telegram"))
        assertNull(topic.copy(id = "").renameTarget("g1", "telegram"))
    }

    @Test
    fun theTopicRequestNamesItselfPerTopicAndTheDialogHeading() {
        val a = RenameRequest.Topic(TopicTarget("g1", "default", "-1002", "42", "Support"))
        val b = RenameRequest.Topic(TopicTarget("g1", "default", "-1002", "43", "Support"))
        assertEquals("topic-g1-default--1002-42", a.id)
        assertEquals(false, a.id == b.id)
        assertEquals("Rename Topic", a.heading)
        assertEquals("Support", a.current)
    }
}
