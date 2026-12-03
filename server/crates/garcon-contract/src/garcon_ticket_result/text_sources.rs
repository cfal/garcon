use garcon_js::json::UnpairedSurrogateSources;
use serde_json::Value;

struct ResultText<'value, 'source> {
    body: &'value Value,
    sources: UnpairedSurrogateSources<'source>,
}

impl ResultText<'_, '_> {
    fn text(&self, select: impl Fn(&Value) -> Option<&Value>) -> bool {
        self.sources.get(self.body, select).is_some()
    }

    fn fields(&self, select: impl Fn(&Value) -> Option<&Value>, fields: &[&str]) -> bool {
        fields
            .iter()
            .any(|field| self.text(|root| select(root)?.get(*field)))
    }

    fn items(
        &self,
        select: impl Fn(&Value) -> Option<&Value>,
        check: impl Fn(usize) -> bool,
    ) -> bool {
        select(self.body)
            .and_then(Value::as_array)
            .is_some_and(|items| (0..items.len()).any(check))
    }

    fn owner(&self, select: impl Fn(&Value) -> Option<&Value>) -> bool {
        self.fields(select, &["ownerKey", "username"])
    }

    fn labels(&self, select: impl Fn(&Value) -> Option<&Value>) -> bool {
        self.items(&select, |index| self.text(|root| select(root)?.get(index)))
    }

    fn ticket(&self, select: impl Fn(&Value) -> Option<&Value>) -> bool {
        self.fields(&select, &["title", "description", "project"])
            || self.labels(|root| select(root)?.get("labels"))
            || self.owner(|root| select(root)?.get("assignee"))
            || self.fields(|root| select(root)?.get("createdBy"), &["username"])
    }

    fn comment(&self, select: impl Fn(&Value) -> Option<&Value>) -> bool {
        self.fields(&select, &["body"])
            || self.fields(|root| select(root)?.get("author"), &["username"])
    }

    fn change(&self, select: impl Fn(&Value) -> Option<&Value>) -> bool {
        let field = select(self.body)
            .and_then(|change| change.get("field"))
            .and_then(Value::as_str);
        ["before", "after"].into_iter().any(|side| match field {
            Some("title" | "description" | "project") => self.text(|root| select(root)?.get(side)),
            Some("labels") => self.labels(|root| select(root)?.get(side)),
            Some("assignee") => self.owner(|root| select(root)?.get(side)),
            _ => false,
        })
    }

    fn activity(&self, select: impl Fn(&Value) -> Option<&Value>) -> bool {
        if self.fields(|root| select(root)?.get("actor"), &["username"]) {
            return true;
        }
        match select(self.body)
            .and_then(|entry| entry.get("action"))
            .and_then(Value::as_str)
        {
            Some("created") => self.ticket(|root| select(root)?.get("ticket")),
            Some("updated" | "claimed" | "released" | "closed" | "reopened") => self.items(
                |root| select(root)?.get("changes"),
                |index| self.change(|root| select(root)?.get("changes")?.get(index)),
            ),
            Some("comment-added" | "comment-edited" | "comment-removed") => {
                self.fields(select, &["before", "after"])
            }
            _ => false,
        }
    }
}

// IDs and enums already reject the normalized replacement; only free text needs the source token.
pub(super) fn contains_unpaired(
    body: &Value,
    source: &str,
    command: &str,
) -> Result<bool, serde_json::Error> {
    let text = ResultText {
        body,
        sources: UnpairedSurrogateSources::new(source)?,
    };
    if text.text(|root| root.get("message")) {
        return Ok(true);
    }
    Ok(match command {
        "list" => {
            text.fields(
                |root| root.get("context")?.get("filters"),
                &["project", "label", "query"],
            ) || text.owner(|root| root.get("context")?.get("filters")?.get("assignee"))
                || text.items(
                    |root| root.get("data")?.get("items"),
                    |index| text.ticket(|root| root.get("data")?.get("items")?.get(index)),
                )
        }
        "read" => {
            text.ticket(|root| root.get("data")?.get("ticket"))
                || text.items(
                    |root| root.get("data")?.get("comments")?.get("items"),
                    |index| {
                        text.comment(|root| {
                            root.get("data")?.get("comments")?.get("items")?.get(index)
                        })
                    },
                )
        }
        "history" => text.items(
            |root| root.get("data")?.get("items"),
            |index| text.activity(|root| root.get("data")?.get("items")?.get(index)),
        ),
        _ => false,
    })
}
