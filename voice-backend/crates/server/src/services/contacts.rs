//! Contacts: one row per phone number in an organisation. Added by hand,
//! from a spreadsheet, or from a campaign import. A second import of the
//! same number fills in what is missing and never wipes what is there.

use common::{ids::TenantId, AppError};
use serde::Deserialize;
use serde_json::{Map, Value};
use uuid::Uuid;

use super::phone;

/// Most rows in one import.
pub const MAX_IMPORT: usize = 5000;
const MAX_TAGS: usize = 20;
const MAX_DETAILS: usize = 30;

/// A contact as typed or imported.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ContactInput {
    /// Any common way of writing it; stored as E.164.
    pub phone: String,
    /// Name.
    #[serde(default)]
    pub name: Option<String>,
    /// City or area.
    #[serde(default)]
    pub location: Option<String>,
    /// Email.
    #[serde(default)]
    pub email: Option<String>,
    /// Labels such as "wedding" or "2026 expo".
    #[serde(default)]
    pub tags: Vec<String>,
    /// Free text.
    #[serde(default)]
    pub notes: Option<String>,
    /// Other columns (event date, occasion, guests…), text values.
    #[serde(default)]
    pub details: Map<String, Value>,
}

/// A checked contact, ready to store.
#[derive(Debug, Clone, PartialEq)]
pub struct Contact {
    /// E.164.
    pub phone: String,
    /// Name ("" when unknown).
    pub name: String,
    /// City or area.
    pub location: Option<String>,
    /// Email.
    pub email: Option<String>,
    /// Lower-case, unique labels.
    pub tags: Vec<String>,
    /// Free text.
    pub notes: Option<String>,
    /// Other columns, text values only.
    pub details: Map<String, Value>,
}

fn text(v: Option<String>, max: usize, what: &str) -> Result<Option<String>, String> {
    let Some(v) = v else { return Ok(None) };
    let v = v.trim();
    if v.is_empty() {
        return Ok(None);
    }
    if v.chars().count() > max {
        return Err(format!("{what} is longer than {max} characters"));
    }
    if v.chars().any(|c| c.is_control() && c != '\n') {
        return Err(format!("{what} contains control characters"));
    }
    Ok(Some(v.to_owned()))
}

impl ContactInput {
    /// Checks and tidies the input; the error says what is wrong in words
    /// a person can act on.
    pub fn clean(self) -> Result<Contact, String> {
        let phone = phone::normalize(&self.phone).map_err(str::to_owned)?;
        let name = text(self.name, 100, "name")?.unwrap_or_default();
        let location = text(self.location, 200, "location")?;
        let email = text(self.email, 200, "email")?;
        if let Some(e) = &email {
            let ok = e.split_once('@').is_some_and(|(u, d)| {
                !u.is_empty() && d.contains('.') && !d.starts_with('.') && !d.ends_with('.')
            }) && !e.contains(char::is_whitespace);
            if !ok {
                return Err("email is not an email address".to_owned());
            }
        }
        let notes = text(self.notes, 2000, "notes")?;
        let mut tags: Vec<String> = Vec::new();
        for t in self.tags {
            let t = t.trim().to_lowercase();
            if t.is_empty() || tags.contains(&t) {
                continue;
            }
            if t.chars().count() > 40 {
                return Err("a tag is longer than 40 characters".to_owned());
            }
            tags.push(t);
        }
        if tags.len() > MAX_TAGS {
            return Err(format!("at most {MAX_TAGS} tags"));
        }
        let mut details = Map::new();
        for (k, v) in self.details {
            let key = k.trim().to_lowercase().replace([' ', '-'], "_");
            if key.is_empty()
                || key.len() > 60
                || !key.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
            {
                return Err(format!(
                    "column `{k}` needs a simple name (letters, digits, _)"
                ));
            }
            let value = match v {
                Value::Null => continue,
                Value::String(s) => s.trim().to_owned(),
                Value::Number(n) => n.to_string(),
                Value::Bool(b) => b.to_string(),
                _ => return Err(format!("`{k}` must be text")),
            };
            if value.is_empty() {
                continue;
            }
            if value.chars().count() > 500 {
                return Err(format!("`{k}` is longer than 500 characters"));
            }
            details.insert(key, Value::String(value));
        }
        if details.len() > MAX_DETAILS {
            return Err(format!("at most {MAX_DETAILS} extra columns"));
        }
        Ok(Contact {
            phone,
            name,
            location,
            email,
            tags,
            notes,
            details,
        })
    }
}

/// Adds the contact, or merges it into the one with the same phone: empty
/// fields are filled, tags are added, existing values are kept. Returns
/// the contact's id and whether it was new.
pub async fn upsert(
    tx: &mut sqlx::PgConnection,
    tenant: TenantId,
    c: &Contact,
    source: &str,
) -> Result<(Uuid, bool), AppError> {
    let row: (Uuid, bool) = sqlx::query_as(
        "INSERT INTO contacts (id, tenant_id, phone, name, location, email, tags, notes, details, source) \
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10) \
         ON CONFLICT (tenant_id, phone) DO UPDATE SET \
           name = CASE WHEN contacts.name = '' THEN EXCLUDED.name ELSE contacts.name END, \
           location = COALESCE(contacts.location, EXCLUDED.location), \
           email = COALESCE(contacts.email, EXCLUDED.email), \
           notes = COALESCE(contacts.notes, EXCLUDED.notes), \
           tags = ARRAY(SELECT DISTINCT unnest(contacts.tags || EXCLUDED.tags) ORDER BY 1), \
           details = EXCLUDED.details || contacts.details, \
           updated_at = now() \
         RETURNING id, (xmax = 0)",
    )
    .bind(Uuid::now_v7())
    .bind(tenant.0)
    .bind(&c.phone)
    .bind(&c.name)
    .bind(&c.location)
    .bind(&c.email)
    .bind(&c.tags)
    .bind(&c.notes)
    .bind(Value::Object(c.details.clone()))
    .bind(source)
    .fetch_one(&mut *tx)
    .await?;
    Ok(row)
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn input(v: Value) -> ContactInput {
        serde_json::from_value(v).unwrap()
    }

    #[test]
    fn tidies_a_contact() {
        let c = input(json!({
            "phone": "98765 43210", "name": "  Priya ", "location": "", "email": "p@x.in",
            "tags": ["Wedding", "wedding", " Expo "], "details": { "Event Date": "27/11/2026", "guests": 15, "x": null }
        }))
        .clean()
        .unwrap();
        assert_eq!(c.phone, "+919876543210");
        assert_eq!(c.name, "Priya");
        assert_eq!(c.location, None);
        assert_eq!(c.tags, ["wedding", "expo"]);
        assert_eq!(
            Value::Object(c.details),
            json!({ "event_date": "27/11/2026", "guests": "15" })
        );
    }

    #[test]
    fn says_what_is_wrong() {
        let err = |v: Value| input(v).clean().unwrap_err();
        assert!(err(json!({ "phone": "12" })).contains("country code"));
        assert!(err(json!({ "phone": "9876543210", "email": "nope" })).contains("email"));
        assert!(err(json!({ "phone": "9876543210", "name": "x".repeat(101) })).contains("name"));
        assert!(
            err(json!({ "phone": "9876543210", "details": { "a b!": "1" } }))
                .contains("simple name")
        );
        assert!(err(json!({ "phone": "9876543210", "details": { "k": [1] } })).contains("text"));
    }
}
