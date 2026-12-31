package com.garconcode.garcon

import com.garconcode.garcon.policy.*
import org.junit.Assert.*
import org.junit.Test

class CanonicalUrlTest {
    @Test fun typedIpv6CompressesFirstLongestRunOnly() {
        for ((input, canonical) in mapOf(
            "0:0:0:0:0:0:0:0" to "::",
            "A:0:0:B:0:0:C:D" to "a::b:0:0:c:d",
            "1:0:2:3:4:5:6:7" to "1:0:2:3:4:5:6:7",
            "1:2:3:4:5:0:0:0" to "1:2:3:4:5::",
            "::FFFF:192.168.0.1" to "::ffff:c0a8:1"
        )) {
            val typed = "https://[$input]:8443/"
            if (input != canonical) assertNull(CanonicalUrl.parse(typed))
            assertEquals("https://[$canonical]:8443/", Deployment.parse(typed).url.text)
        }
    }

    @Test fun rejectsAmbiguousHostsAndPorts() {
        for (authority in listOf("[1::2::3]", "[:::]", "[1:2:3:4:5:6:7:8::]", "[]", "[1:2]",
                "[::ffff:01.2.3.4]", "[::1]:", "[::1]host", "127.0.01.1", "0xff", "x.42",
                "a:01", "a:65536", "a:443", "@a", "a:b@host", "a%00", "...", "A", "a:")) {
            assertNull(authority, CanonicalUrl.parse("https://$authority/"))
        }
    }

    @Test fun separatesPathAndQueryRules() {
        val url = requireNotNull(CanonicalUrl.parse("https://[::1]:4000/a?q=%20#part?1"))
        assertEquals("[::1]", url.hostText)
        assertEquals(4000, url.port)
        assertEquals("/a", url.path)
        assertEquals("q=%20", url.query)
        assertEquals("part?1", url.fragment)
        for (path in listOf(".", "%2e.", ".%2E", "%2E%2e", ".\n", "?q='", "c\\b", "é")) {
            assertNull(path, CanonicalUrl.parse("https://a/$path"))
        }
        val deployment = Deployment.parse("https://a/")
        for (path in listOf("/a%2fb", "/a//b")) {
            assertFalse(deployment.allows(requireNotNull(CanonicalUrl.parse("https://a$path"))))
            assertFalse(ExternalLinkPolicy.allows(deployment, deployment.url,
                requireNotNull(CanonicalUrl.parse("https://b$path"))))
        }
    }

    @Test fun candidateCannotRequestHostActionsOrPrompts() {
        val deployment = Deployment.parse("https://example.test/")
        for (url in listOf("garcon-host://page-ready/", "garcon-host://switch-server/",
                "garcon-host://reload-server/", "https://outside.test/")) {
            assertEquals(Action.DENY, NavigationPolicy.decide(deployment, NavigationTarget.parse(url), committed = false))
        }
        assertEquals(Action.ALLOW, NavigationPolicy.decide(deployment, deployment.url, committed = false))
    }

    @Test fun rejectsZeroAndPaddedPorts() {
        for (host in listOf("host", "[::1]")) for (port in listOf("0", "080", "0443")) {
            val text = "https://$host:$port/"
            assertNull(CanonicalUrl.parse(text))
            val error = assertThrows(IllegalArgumentException::class.java) { Deployment.parse(text) }
            assertEquals("Enter a complete HTTP or HTTPS server URL.", error.message)
        }
    }

    @Test fun subframesRequireCanonicalWebTargets() {
        val deployment = Deployment.parse("https://a.test/")
        for (text in listOf("https://user@b.test/", "https://b.test:443/", "http://b.test:080/")) {
            assertEquals(Action.DENY, NavigationPolicy.decide(deployment, NavigationTarget.parse(text), mainFrame = false))
        }
    }
}
