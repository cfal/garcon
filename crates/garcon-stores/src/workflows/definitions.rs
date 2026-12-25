use rusqlite::{Connection, OptionalExtension, params};

use super::{
    errors::{FaultResult, conflict, not_found},
    limits::PAGE_SIZE,
    receipts::with_receipt,
    records::{
        Cursor, DefinitionSummary, DeleteDefinitionRequest, DeletedDefinition, Page, PinnedBundle,
        PublishRequest, PublishedRevision, StoredBundle,
    },
    store::{Int, json_column, rows, uint},
    validation,
};

pub(crate) fn put_bundle(db: &Connection, pinned: &PinnedBundle, now: &str) -> FaultResult<()> {
    let byte_size = validation::bundle(pinned)?;
    let canonical = serde_json::to_string(&pinned.bundle)?;
    let existing: Option<String> = db
        .prepare_cached("SELECT bundle_json FROM workflow_bundles WHERE digest = ?")?
        .query_row([&pinned.digest], |row| row.get(0))
        .optional()?;
    match existing {
        Some(existing) if existing == canonical => Ok(()),
        Some(_) => Err(conflict(
            "This bundle digest already pins different source content.",
        )),
        None => {
            db.prepare_cached("INSERT INTO workflow_bundles VALUES (?, ?, ?, ?)")?
                .execute(params![pinned.digest, canonical, Int(byte_size), now])?;
            Ok(())
        }
    }
}

pub(crate) fn bundle(db: &Connection, digest: &str) -> FaultResult<Option<StoredBundle>> {
    Ok(db
        .prepare_cached(
            "SELECT digest, bundle_json, byte_size, created_at FROM workflow_bundles WHERE digest = ?",
        )?
        .query_row([digest], |row| {
            Ok(StoredBundle {
                digest: row.get(0)?,
                bundle: json_column(row, 1)?,
                byte_size: uint(row, 2)?,
                created_at: row.get(3)?,
            })
        })
        .optional()?)
}

pub(crate) fn publish(
    db: &Connection,
    request: &PublishRequest,
    now: &str,
) -> FaultResult<PublishedRevision> {
    with_receipt(db, &request.receipt, || {
        validation::id("definitionId", &request.definition_id)?;
        validation::name("name", &request.name)?;
        let current: Option<(u32, Option<String>)> = db
            .prepare_cached(
                "SELECT head_revision, deleted_at FROM workflow_definitions WHERE id = ?",
            )?
            .query_row([&request.definition_id], |row| {
                Ok((row.get(0)?, row.get(1)?))
            })
            .optional()?;
        let revision = match (current, request.expected_head) {
            (None, None) => 1,
            (Some((_, Some(_))), _) => return Err(conflict("This definition was deleted.")),
            (Some((head, None)), Some(expected)) if head == expected => head + 1,
            (None, Some(_)) => return Err(not_found("The workflow definition does not exist.")),
            (Some(_), _) => {
                return Err(conflict(
                    "The workflow definition changed since it was loaded.",
                ));
            }
        };
        if revision == 1 && request.receipt.actor.starts_with("chat:") {
            let ids = db.prepare_cached("SELECT id FROM workflow_definitions WHERE name = ? AND deleted_at IS NULL ORDER BY sequence")?
                .query_map([&request.name], |row| row.get(0))?
                .collect::<Result<Vec<String>, _>>()?;
            if let Some(message) = super::errors::duplicate_name(&ids) {
                return Err(conflict(message));
            }
        }
        put_bundle(db, &request.bundle, now)?;
        if revision == 1 {
            db.prepare_cached(
                "INSERT INTO workflow_definitions (id, name, head_revision, updated_at) VALUES (?, ?, 1, ?)",
            )?
            .execute(params![request.definition_id, request.name, now])?;
        } else {
            db.prepare_cached(
                "UPDATE workflow_definitions SET name = ?, head_revision = ?, updated_at = ? WHERE id = ?",
            )?
            .execute(params![request.name, revision, now, request.definition_id])?;
        }
        db.prepare_cached("INSERT INTO workflow_revisions VALUES (?, ?, ?, ?, ?, ?)")?
            .execute(params![
                request.definition_id,
                revision,
                request.name,
                request.bundle.digest,
                now,
                request.receipt.actor
            ])?;
        Ok(PublishedRevision {
            definition_id: request.definition_id.clone(),
            revision,
            name: request.name.clone(),
            bundle_digest: request.bundle.digest.clone(),
            published_at: now.to_owned(),
            published_by: request.receipt.actor.clone(),
        })
    })
}

pub(crate) fn retain_head(db: &Connection, definition_id: &str, revision: u32) -> FaultResult<()> {
    let current: Option<(u32, Option<String>)> = db
        .prepare_cached("SELECT head_revision, deleted_at FROM workflow_definitions WHERE id = ?")?
        .query_row([definition_id], |row| Ok((row.get(0)?, row.get(1)?)))
        .optional()?;
    match current {
        None => Err(conflict("The workflow definition does not exist.")),
        Some((_, Some(_))) => Err(conflict("This definition was deleted.")),
        Some((head, None)) if head == revision => Ok(()),
        Some(_) => Err(conflict(
            "The workflow definition changed since it was loaded.",
        )),
    }
}

pub(crate) fn delete_definition(
    db: &Connection,
    request: &DeleteDefinitionRequest,
    now: &str,
) -> FaultResult<DeletedDefinition> {
    with_receipt(db, &request.receipt, || {
        let changed = db
            .prepare_cached(
                "UPDATE workflow_definitions SET deleted_at = ?, updated_at = ?
                 WHERE id = ? AND head_revision = ? AND deleted_at IS NULL",
            )?
            .execute(params![
                now,
                now,
                request.definition_id,
                request.expected_head
            ])?;
        if changed == 0 {
            return Err(conflict(
                "The workflow definition changed or was already deleted.",
            ));
        }
        Ok(DeletedDefinition {
            definition_id: request.definition_id.clone(),
            deleted_at: now.to_owned(),
        })
    })
}

pub(crate) fn revision(
    db: &Connection,
    definition_id: &str,
    revision: u32,
) -> FaultResult<Option<(PublishedRevision, bool)>> {
    Ok(db
        .prepare_cached(
            "SELECT r.definition_id, r.revision, r.name, r.bundle_digest, r.published_at, r.published_by,
                    d.deleted_at IS NOT NULL
             FROM workflow_revisions r JOIN workflow_definitions d ON d.id = r.definition_id
             WHERE r.definition_id = ? AND r.revision = ?",
        )?
        .query_row(params![definition_id, revision], |row| {
            Ok((published(row)?, row.get(6)?))
        })
        .optional()?)
}

pub(crate) fn definitions(
    db: &Connection,
    cursor: Option<Cursor>,
) -> FaultResult<Page<DefinitionSummary>> {
    let items = rows(
        db,
        "SELECT d.sequence, d.id, d.name, d.head_revision, r.bundle_digest, d.updated_at
         FROM workflow_definitions d
         JOIN workflow_revisions r ON r.definition_id = d.id AND r.revision = d.head_revision
         WHERE d.deleted_at IS NULL AND d.sequence < ? ORDER BY d.sequence DESC LIMIT ?",
        params![upper(cursor), PAGE_SIZE as i64 + 1],
        |row| {
            Ok((
                uint(row, 0)?,
                DefinitionSummary {
                    id: row.get(1)?,
                    name: row.get(2)?,
                    head_revision: row.get(3)?,
                    bundle_digest: row.get(4)?,
                    updated_at: row.get(5)?,
                },
            ))
        },
    )?;
    Ok(page(items))
}

pub(crate) fn missing(db: &Connection, definition_ids: &[String]) -> FaultResult<Vec<String>> {
    let ids = serde_json::to_string(definition_ids)?;
    rows(
        db,
        "SELECT value FROM json_each(?) WHERE NOT EXISTS (
             SELECT 1 FROM workflow_definitions d
             WHERE d.id = value AND d.deleted_at IS NULL
         )",
        [ids],
        |row| row.get(0),
    )
}

pub(crate) fn revisions(
    db: &Connection,
    definition_id: &str,
    cursor: Option<Cursor>,
) -> FaultResult<Page<PublishedRevision>> {
    let items = rows(
        db,
        "SELECT definition_id, revision, name, bundle_digest, published_at, published_by
         FROM workflow_revisions WHERE definition_id = ? AND revision < ?
         ORDER BY revision DESC LIMIT ?",
        params![definition_id, upper(cursor), PAGE_SIZE as i64 + 1],
        |row| Ok((u64::from(row.get::<_, u32>(1)?), published(row)?)),
    )?;
    Ok(page(items))
}

fn published(row: &rusqlite::Row<'_>) -> rusqlite::Result<PublishedRevision> {
    Ok(PublishedRevision {
        definition_id: row.get(0)?,
        revision: row.get(1)?,
        name: row.get(2)?,
        bundle_digest: row.get(3)?,
        published_at: row.get(4)?,
        published_by: row.get(5)?,
    })
}

pub(crate) fn lower(cursor: Option<Cursor>) -> i64 {
    cursor.map_or(0, |cursor| i64::try_from(cursor).unwrap_or(i64::MAX))
}

pub(crate) fn upper(cursor: Option<Cursor>) -> i64 {
    cursor.map_or(i64::MAX, |cursor| i64::try_from(cursor).unwrap_or(i64::MAX))
}

pub(crate) fn page<T>(mut items: Vec<(u64, T)>) -> Page<T> {
    let next_cursor = if items.len() > PAGE_SIZE {
        items.truncate(PAGE_SIZE);
        items.last().map(|(cursor, _)| *cursor)
    } else {
        None
    };
    Page {
        items: items.into_iter().map(|(_, item)| item).collect(),
        next_cursor,
    }
}
