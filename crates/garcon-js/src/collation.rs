use std::{cmp::Ordering, sync::LazyLock};

use icu_collator::{
    CollatorBorrowed, CollatorPreferences,
    options::{CollatorOptions, Strength},
    preferences::CollationNumericOrdering,
};

pub struct Collation(CollatorBorrowed<'static>);

impl Collation {
    pub fn english() -> &'static Self {
        static COLLATION: LazyLock<Collation> = LazyLock::new(|| {
            let collator = CollatorBorrowed::try_new(Default::default(), Default::default())
                .expect("compiled English collation");
            Collation(collator)
        });
        &COLLATION
    }

    pub fn english_numeric_base() -> &'static Self {
        static COLLATION: LazyLock<Collation> = LazyLock::new(|| {
            let mut preferences = CollatorPreferences::default();
            preferences.numeric_ordering = Some(CollationNumericOrdering::True);
            let mut options = CollatorOptions::default();
            options.strength = Some(Strength::Primary);
            let collator = CollatorBorrowed::try_new(preferences, options)
                .expect("compiled numeric English collation");
            Collation(collator)
        });
        &COLLATION
    }

    pub fn compare(&self, left: &str, right: &str) -> Ordering {
        self.0.compare(left, right)
    }
}
