use axum::{
    Router,
    extract::{Path, State},
    http::HeaderMap,
    response::Html,
    routing::get,
};

use askama::Template;

use super::{chrome, session};
use crate::pages::{ContentEditPage, ContentPage};
use crate::{error::Result, http::Operator};

pub(super) fn routes() -> Router<Operator> {
    Router::new()
        .route("/content", get(index))
        .route("/content/new", get(new))
        .route("/content/{id}", get(edit))
}

async fn index(State(app): State<Operator>, headers: HeaderMap) -> Result<Html<String>> {
    let checked = session(&app, &headers)?;
    let entries = app.storage.call(|db| Box::pin(db.content_entries())).await?;
    let page = ContentPage {
        chrome: chrome(&checked, "content"),
        entries,
    };
    Ok(Html(page.render()?))
}

async fn new(State(app): State<Operator>, headers: HeaderMap) -> Result<Html<String>> {
    editor(&app, &headers, None)
}

async fn edit(State(app): State<Operator>, headers: HeaderMap, Path(id): Path<i64>) -> Result<Html<String>> {
    editor(&app, &headers, Some(id))
}

fn editor(app: &Operator, headers: &HeaderMap, id: Option<i64>) -> Result<Html<String>> {
    let checked = session(app, headers)?;
    let page = ContentEditPage {
        chrome: chrome(&checked, "content-editor"),
        id,
        max_pairs: hopaganda_proto::MAX_PAIRS,
    };
    Ok(Html(page.render()?))
}
