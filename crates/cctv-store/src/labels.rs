use crate::{Error, Result, Store};
use sqlx::{FromRow, PgConnection, query, query_as};
use std::collections::HashMap;

pub const LABEL_COLORS: [&str; 8] = [
    "red", "amber", "green", "teal", "blue", "violet", "pink", "gray",
];

#[derive(Debug, Clone, PartialEq, Eq, FromRow)]
pub struct Label {
    pub id: i64,
    pub name: String,
    pub color: String,
}

fn name_taken(e: sqlx::Error) -> Error {
    match &e {
        sqlx::Error::Database(d) if d.is_unique_violation() => Error::Conflict("label_exists"),
        _ => e.into(),
    }
}

impl Store {
    /// Labels with the number of people who carry them.
    pub async fn labels(&self) -> Result<Vec<(Label, i64)>> {
        let rows: Vec<(i64, String, String, i64)> = query_as(
            "SELECT l.id, l.name, l.color, count(p.id) FROM labels l
             LEFT JOIN person_labels pl ON pl.label_id = l.id
             LEFT JOIN people p ON p.id = pl.person_id AND p.erased_at IS NULL
             GROUP BY l.id ORDER BY l.id",
        )
        .fetch_all(self.db()?)
        .await?;
        Ok(rows
            .into_iter()
            .map(|(id, name, color, n)| (Label { id, name, color }, n))
            .collect())
    }

    pub async fn create_label(&self, name: &str, color: &str) -> Result<Label> {
        query_as("INSERT INTO labels(name, color) VALUES ($1,$2) RETURNING *")
            .bind(name)
            .bind(color)
            .fetch_one(self.db()?)
            .await
            .map_err(name_taken)
    }

    pub async fn update_label(
        &self,
        id: i64,
        name: Option<&str>,
        color: Option<&str>,
    ) -> Result<Label> {
        let mut p = self.people_tx().await?;
        let label = query_as(
            "UPDATE labels SET name = coalesce($2, name), color = coalesce($3, color) WHERE id = $1 RETURNING *",
        )
        .bind(id)
        .bind(name)
        .bind(color)
        .fetch_one(&mut *p.tx)
        .await
        .map_err(name_taken)?;
        p.commit().await?;
        Ok(label)
    }

    pub async fn delete_label(&self, id: i64) -> Result<()> {
        let mut p = self.people_tx().await?;
        if query("DELETE FROM labels WHERE id = $1")
            .bind(id)
            .execute(&mut *p.tx)
            .await?
            .rows_affected()
            == 0
        {
            return Err(Error::NotFound);
        }
        p.commit().await
    }

    /// Replaces a person's labels. Unknown ids fail with `unknown_label`.
    pub async fn set_labels(&self, person_id: i64, label_ids: &[i64]) -> Result<()> {
        let mut p = self.people_tx().await?;
        let _: i64 = sqlx::query_scalar("SELECT id FROM people WHERE id = $1 FOR UPDATE")
            .bind(person_id)
            .fetch_one(&mut *p.tx)
            .await?;
        query("DELETE FROM person_labels WHERE person_id = $1")
            .bind(person_id)
            .execute(&mut *p.tx)
            .await?;
        query("INSERT INTO person_labels(person_id, label_id) SELECT $1, l FROM (SELECT DISTINCT unnest($2::bigint[]) l) x")
            .bind(person_id)
            .bind(label_ids)
            .execute(&mut *p.tx)
            .await
            .map_err(|e| match &e {
                sqlx::Error::Database(d) if d.is_foreign_key_violation() => Error::Conflict("unknown_label"),
                _ => e.into(),
            })?;
        p.commit().await
    }
}

/// Labels of several people, in id order.
pub(crate) async fn labels_of(
    c: &mut PgConnection,
    people: &[i64],
) -> Result<HashMap<i64, Vec<Label>>> {
    let rows: Vec<(i64, i64, String, String)> = query_as(
        "SELECT pl.person_id, l.id, l.name, l.color FROM person_labels pl JOIN labels l ON l.id = pl.label_id
         WHERE pl.person_id = ANY($1) ORDER BY l.id",
    )
    .bind(people)
    .fetch_all(c)
    .await?;
    let mut out: HashMap<i64, Vec<Label>> = HashMap::new();
    for (person, id, name, color) in rows {
        out.entry(person)
            .or_default()
            .push(Label { id, name, color });
    }
    Ok(out)
}
