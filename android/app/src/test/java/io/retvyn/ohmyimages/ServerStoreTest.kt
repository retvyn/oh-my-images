package io.retvyn.ohmyimages

import android.content.SharedPreferences
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

class ServerStoreTest {

    @Test
    fun normalizeAndValidateUrl_normalizesValidHttpAndHttps() {
        assertEquals(
            "https://img.example.com",
            ServerStore.normalizeAndValidateUrl("  HTTPS://Img.Example.COM///  ").getOrThrow(),
        )
        assertEquals(
            "http://10.0.2.2:8080",
            ServerStore.normalizeAndValidateUrl("http://10.0.2.2:8080/").getOrThrow(),
        )
        assertEquals(
            "https://example.com",
            ServerStore.normalizeAndValidateUrl("https://example.com:443/").getOrThrow(),
        )
        assertEquals(
            "http://example.com",
            ServerStore.normalizeAndValidateUrl("http://example.com:80").getOrThrow(),
        )
        assertEquals(
            "https://example.com/gallery",
            ServerStore.normalizeAndValidateUrl("https://example.com/gallery///").getOrThrow(),
        )
        assertEquals(
            "http://[::1]:8080",
            ServerStore.normalizeAndValidateUrl("http://[::1]:8080/").getOrThrow(),
        )
    }

    @Test
    fun normalizeAndValidateUrl_rejectsUnsafeAndMalformedUrls() {
        val invalidInputs = listOf(
            "",
            "   ",
            "example.com",
            "ftp://example.com",
            "javascript:alert(1)",
            "file:///etc/passwd",
            "data:text/html,hi",
            "intent://scan/#Intent",
            "https://user:pass@example.com",
            "https://example.com?foo=bar",
            "https://example.com#section",
            "https://example .com",
            "https://",
            "http://127.0.0.1:0",
            "http://127.0.0.1:0/",
            "http://127.0.0.1:",
            "http://127.0.0.1:70000",
        )
        for (input in invalidInputs) {
            assertTrue("Expected failure for '$input'", ServerStore.normalizeAndValidateUrl(input).isFailure)
        }
    }

    @Test
    fun isSameOrigin_matchesSchemeHostAndEffectivePort() {
        assertTrue(
            ServerStore.isSameOrigin("http://example.com:80/photos", "http://EXAMPLE.COM"),
        )
        assertTrue(
            ServerStore.isSameOrigin("https://img.example.com/api/v1/oauth/callback", "https://img.example.com:443"),
        )
        assertFalse(
            ServerStore.isSameOrigin("http://example.com", "https://example.com"),
        )
        assertFalse(
            ServerStore.isSameOrigin("http://127.0.0.1:8080", "http://127.0.0.1:8081"),
        )
    }

    @Test
    fun storePersistence_savesActivatesUpdatesAndDeletesProfiles() {
        val prefs = InMemorySharedPreferences()
        val store = ServerStore(prefs)

        assertNull(store.getActiveProfile())
        assertTrue(store.listProfiles().isEmpty())

        val p1 = store.saveAndActivate("http://10.0.2.2:8080/", "Local", nowMs = 100L).getOrThrow()
        assertEquals("http://10.0.2.2:8080", p1.baseUrl)
        assertEquals("Local", p1.label)
        assertEquals(p1.id, store.getActiveProfile()?.id)

        val p2 = store.saveAndActivate("https://img.example.com/", null, nowMs = 200L).getOrThrow()
        assertEquals("img.example.com", p2.label)
        assertEquals(p2.id, store.getActiveProfile()?.id)

        // Updating same URL preserves id and updates timestamp/label
        val p1Updated = store.saveAndActivate("http://10.0.2.2:8080", "Emulator", nowMs = 300L).getOrThrow()
        assertEquals(p1.id, p1Updated.id)
        assertEquals("Emulator", p1Updated.label)
        assertEquals(2, store.listProfiles().size)
        assertEquals(p1.id, store.getActiveProfile()?.id)

        // Switching active profile
        assertNotNull(store.setActive(p2.id, nowMs = 400L))
        assertEquals(p2.id, store.getActiveProfile()?.id)

        // Deleting active profile falls back to remaining profile
        val remaining = store.deleteProfile(p2.id)
        assertEquals(1, remaining.size)
        assertEquals(p1.id, store.getActiveProfile()?.id)

        store.clearAll()
        assertNull(store.getActiveProfile())
        assertTrue(store.listProfiles().isEmpty())
    }

    private class InMemorySharedPreferences : SharedPreferences {
        private val data = linkedMapOf<String, Any?>()

        override fun getAll(): MutableMap<String, *> = data.toMutableMap()
        override fun getString(key: String?, defValue: String?): String? = data[key] as? String ?: defValue
        override fun getStringSet(key: String?, defValues: MutableSet<String>?): MutableSet<String>? = defValues
        override fun getInt(key: String?, defValue: Int): Int = data[key] as? Int ?: defValue
        override fun getLong(key: String?, defValue: Long): Long = data[key] as? Long ?: defValue
        override fun getFloat(key: String?, defValue: Float): Float = data[key] as? Float ?: defValue
        override fun getBoolean(key: String?, defValue: Boolean): Boolean = data[key] as? Boolean ?: defValue
        override fun contains(key: String?): Boolean = data.containsKey(key)
        override fun registerOnSharedPreferenceChangeListener(listener: SharedPreferences.OnSharedPreferenceChangeListener?) {}
        override fun unregisterOnSharedPreferenceChangeListener(listener: SharedPreferences.OnSharedPreferenceChangeListener?) {}

        override fun edit(): SharedPreferences.Editor = object : SharedPreferences.Editor {
            private val pending = linkedMapOf<String, Any?>()
            private var clearAll = false

            override fun putString(key: String?, value: String?) = apply { if (key != null) pending[key] = value }
            override fun putStringSet(key: String?, values: MutableSet<String>?) = this
            override fun putInt(key: String?, value: Int) = apply { if (key != null) pending[key] = value }
            override fun putLong(key: String?, value: Long) = apply { if (key != null) pending[key] = value }
            override fun putFloat(key: String?, value: Float) = apply { if (key != null) pending[key] = value }
            override fun putBoolean(key: String?, value: Boolean) = apply { if (key != null) pending[key] = value }
            override fun remove(key: String?) = apply { if (key != null) pending[key] = null }
            override fun clear() = apply { clearAll = true }

            override fun commit(): Boolean {
                apply()
                return true
            }

            override fun apply() {
                if (clearAll) data.clear()
                for ((k, v) in pending) {
                    if (v == null) data.remove(k) else data[k] = v
                }
            }
        }
    }
}
