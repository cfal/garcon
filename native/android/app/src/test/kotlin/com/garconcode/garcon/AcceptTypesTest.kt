package com.garconcode.garcon

import com.garconcode.garcon.session.AcceptTypes
import org.junit.Assert.*
import org.junit.Test

class AcceptTypesTest {
    private fun parse(vararg input: String) = AcceptTypes.parse(arrayOf(*input)) {
        mapOf("json" to "application/json", "md" to "text/markdown")[it]
    }

    @Test fun emptyAndUnknownInputsNeverIndexAnEmptyList() {
        val any = AcceptTypes("*/*", emptyList())
        assertEquals(any, parse())
        assertEquals(any, parse(" "))
        assertEquals(any, parse("image/*", ".unsupported"))
        assertEquals(any, parse("*/*,audio/*"))
    }

    @Test fun mimeFiltersUsePlatformMappingAndPreserveOrder() {
        assertEquals(AcceptTypes("application/json", emptyList()), parse(".JSON,application/json"))
        assertEquals(AcceptTypes("*/*", listOf("image/*", "text/markdown")), parse("image/*", ".md"))
    }
}
