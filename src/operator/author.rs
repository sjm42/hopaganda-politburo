use axum::{
    Router,
    extract::{Path, State},
    http::HeaderMap,
    response::Html,
    routing::get,
};

use super::{session, view};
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
    let mut context = view(&checked);
    context.insert("navigation", "content");
    context.insert("entries", &entries);
    Ok(Html(app.templates.render("content.html", &context)?))
}

async fn new(State(app): State<Operator>, headers: HeaderMap) -> Result<Html<String>> {
    editor(&app, &headers, None)
}

async fn edit(State(app): State<Operator>, headers: HeaderMap, Path(id): Path<i64>) -> Result<Html<String>> {
    editor(&app, &headers, Some(id))
}

fn editor(app: &Operator, headers: &HeaderMap, id: Option<i64>) -> Result<Html<String>> {
    let checked = session(app, headers)?;
    let mut context = view(&checked);
    context.insert("navigation", "content-editor");
    context.insert("id", &id);
    context.insert("max_pairs", &hopaganda_proto::MAX_PAIRS);
    Ok(Html(app.templates.render("content-edit.html", &context)?))
}
