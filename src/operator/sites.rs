use super::*;

pub(super) fn routes() -> Router<Operator> {
    Router::new()
        .route("/sites", get(index).post(create))
        .route("/sites/{id}/rename", post(rename))
        .route("/sites/{id}/delete", post(delete))
        .route("/manage/relays/{id}/site", post(assign))
        .layer(DefaultBodyLimit::max(2048))
}

async fn index(State(app): State<Operator>, headers: HeaderMap) -> Result<Html<String>> {
    let checked = session(&app, &headers)?;
    render(&app, &checked, None).await
}

async fn render(app: &Operator, checked: &Session, issue: Option<&str>) -> Result<Html<String>> {
    let sites = app.storage.call(|db| Box::pin(db.sites())).await?;
    let mut context = view(checked);
    context.insert("navigation", "sites");
    context.insert("sites", &sites);
    context.insert("issue", &issue);
    Ok(Html(app.templates.render("sites.html", &context)?))
}

async fn finish(app: &Operator, checked: &Session, result: Result<()>) -> Result<Response> {
    let (status, issue) = match result {
        Ok(()) => return Ok(Redirect::to("/sites").into_response()),
        Err(Error::Invalid(issue)) => (StatusCode::BAD_REQUEST, issue),
        Err(Error::Conflict(issue)) => (StatusCode::CONFLICT, issue),
        Err(error) => return Err(error),
    };
    Ok((status, render(app, checked, Some(issue)).await?).into_response())
}

#[derive(Deserialize)]
struct SiteName {
    csrf: String,
    name: String,
}

async fn create(State(app): State<Operator>, headers: HeaderMap, Form(form): Form<SiteName>) -> Result<Response> {
    let checked = session(&app, &headers)?;
    auth::verify_csrf(&checked.csrf, &form.csrf)?;
    let result = app
        .storage
        .call(move |db| Box::pin(async move { db.create_site(&form.name).await }))
        .await;
    finish(&app, &checked, result).await
}

async fn rename(
    State(app): State<Operator>,
    Path(id): Path<i64>,
    headers: HeaderMap,
    Form(form): Form<SiteName>,
) -> Result<Response> {
    let checked = session(&app, &headers)?;
    auth::verify_csrf(&checked.csrf, &form.csrf)?;
    let result = app
        .storage
        .call(move |db| Box::pin(async move { db.rename_site(id, &form.name).await }))
        .await;
    finish(&app, &checked, result).await
}

async fn delete(
    State(app): State<Operator>,
    Path(id): Path<i64>,
    headers: HeaderMap,
    Form(form): Form<Change>,
) -> Result<Response> {
    let checked = session(&app, &headers)?;
    auth::verify_csrf(&checked.csrf, &form.csrf)?;
    let result = app.storage.call(move |db| Box::pin(db.delete_site(id))).await;
    finish(&app, &checked, result).await
}

#[derive(Deserialize)]
struct Assignment {
    csrf: String,
    site_id: String,
}

async fn assign(
    State(app): State<Operator>,
    Path(id): Path<DeviceId>,
    headers: HeaderMap,
    Form(form): Form<Assignment>,
) -> Result<Redirect> {
    verify(&app, &headers, &form.csrf)?;
    let site = if form.site_id.is_empty() {
        None
    } else {
        Some(
            form.site_id
                .parse()
                .map_err(|_| Error::Invalid("Choose an existing site or Unassigned."))?,
        )
    };
    app.storage.call(move |db| Box::pin(db.assign_site(id, site))).await?;
    Ok(relay_redirect(id))
}
