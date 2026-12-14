mod grants;
use grants::{check_scope, consume, issue, limit, lookup, open, save, scope_list, scopes, update};
pub(crate) use grants::{pair, revoke};

use crate::{
    config::{self, Config, now},
    launch, mcp,
};
use anyhow::{Context, Result, ensure};
use axum::{
    Form, Json, Router,
    extract::{DefaultBodyLimit, Path as Segment, Query, Request, State},
    http::{HeaderMap, StatusCode as Status, header},
    middleware::{self, Next},
    response::{Html, IntoResponse, Redirect, Response},
    routing::{get, post},
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    fs,
    path::{Path, PathBuf},
    sync::Arc,
};

#[derive(Deserialize, Serialize, PartialEq)]
struct Settings {
    host: String,
    client_id: String,
    callback: String,
}

impl Settings {
    fn validate(&self) -> Result<()> {
        ensure!(
            self.host.contains('.')
                && self
                    .host
                    .split('.')
                    .all(|s| !s.is_empty()
                        && s.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')),
            "Invalid hostname"
        );
        for s in [&self.client_id, &self.callback] {
            let u = url::Url::parse(s)?;
            ensure!(
                u.scheme() == "https"
                    && u.host_str().is_some()
                    && u.username().is_empty()
                    && u.password().is_none()
                    && u.fragment().is_none()
                    && u.query().is_none()
                    && (s == u.as_str() || format!("{s}/") == u.as_str()),
                "Invalid client URL"
            );
        }
        Ok(())
    }
}

struct Auth {
    settings: Settings,
    issuer: String,
    resource: String,
    db: PathBuf,
}

#[derive(Clone)]
pub(crate) struct SendAllowed;

pub(crate) fn install(root: &Path, settings: Vec<String>) -> Result<()> {
    let cfg = Config::load(root)?;
    let file = root.join("remote.json");
    if settings.is_empty() {
        config::load::<Settings>(&file)?.validate()?;
    } else {
        let [host, client_id, callback] = settings
            .try_into()
            .map_err(|_| anyhow::anyhow!("Missing OAuth settings"))?;
        let new = Settings {
            host,
            client_id,
            callback,
        };
        new.validate()?;
        if config::load::<Settings>(&file).ok().as_ref() != Some(&new) {
            revoke(root)?;
            let tmp = root.join("remote.new");
            fs::write(&tmp, serde_json::to_vec_pretty(&new)?)?;
            fs::rename(tmp, &file)?;
        }
    }
    launch::install(root, &cfg, Some("remote"))
}

pub(crate) fn router(root: &Path) -> Result<Router> {
    let cfg = Config::load(root)?;
    let settings: Settings = config::load(&root.join("remote.json"))?;
    settings.validate()?;
    let issuer = format!("https://{}", settings.host);
    let auth = Arc::new(Auth {
        resource: format!("{issuer}/mcp"),
        issuer,
        db: root.join("oauth.sqlite"),
        settings,
    });
    let tools = mcp::router(
        cfg,
        root.join("deliveries.sqlite"),
        "/mcp",
        vec![auth.settings.host.clone()],
        true,
    )
    .route_layer(middleware::from_fn_with_state(auth.clone(), authenticate));
    Ok(Router::new()
        .route("/.well-known/oauth-protected-resource/mcp", get(resource))
        .route("/.well-known/oauth-authorization-server", get(metadata))
        .route("/authorize", get(authorize))
        .route("/approve/{ticket}", get(form).post(approve))
        .route("/token", post(token))
        .route("/register", post(register))
        .layer(DefaultBodyLimit::max(16384))
        .with_state(auth.clone())
        .merge(tools)
        .layer(middleware::from_fn_with_state(auth, host)))
}

async fn host(State(auth): State<Arc<Auth>>, req: Request, next: Next) -> Response {
    if req
        .headers()
        .get(header::HOST)
        .and_then(|s| s.to_str().ok())
        != Some(&auth.settings.host)
    {
        return Status::BAD_REQUEST.into_response();
    }
    let discovery = req.uri().path().starts_with("/.well-known/");
    let mut res = next.run(req).await;
    if discovery {
        res.headers_mut()
            .insert(header::ACCESS_CONTROL_ALLOW_ORIGIN, "*".parse().unwrap());
    }
    res.headers_mut()
        .insert(header::CACHE_CONTROL, "no-store".parse().unwrap());
    res
}

async fn resource(State(a): State<Arc<Auth>>) -> Json<Value> {
    Json(
        json!({"resource":a.resource,"authorization_servers":[format!("{}/",a.issuer)],"scopes_supported":["read","send"],"bearer_methods_supported":["header"]}),
    )
}

async fn metadata(State(a): State<Arc<Auth>>) -> Json<Value> {
    Json(
        json!({"issuer":format!("{}/",a.issuer),"authorization_endpoint":format!("{}/authorize",a.issuer),
        "token_endpoint":format!("{}/token",a.issuer),"registration_endpoint":format!("{}/register",a.issuer),
        "scopes_supported":["read","send"],"response_types_supported":["code"],"grant_types_supported":["authorization_code","refresh_token"],
        "token_endpoint_auth_methods_supported":["none"],"code_challenge_methods_supported":["S256"],"client_id_metadata_document_supported":true}),
    )
}

use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use sha2::{Digest, Sha256};

impl Auth {
    fn access(&self, headers: &HeaderMap) -> Result<bool> {
        let header = headers
            .get(header::AUTHORIZATION)
            .context("Unauthorized")?
            .to_str()?;
        let (scheme, key) = header.split_once(' ').context("Missing bearer")?;
        ensure!(scheme.eq_ignore_ascii_case("Bearer"), "Not bearer");
        let data = lookup(&open(&self.db)?, "access", key)?;
        ensure!(data["resource"] == self.resource, "Wrong resource");
        Ok(scope_list(&data)?.iter().any(|s| s == "send"))
    }

    fn client(&self, db: &rusqlite::Connection, id: &str) -> Result<Vec<String>> {
        if id == self.settings.client_id {
            return scopes("read send");
        }
        scopes(
            lookup(db, "client", id)?["scope"]
                .as_str()
                .context("Unknown client")?,
        )
    }
}

async fn authenticate(State(a): State<Arc<Auth>>, mut req: Request, next: Next) -> Response {
    if let Ok(may_send) = a.access(req.headers()) {
        if may_send {
            req.extensions_mut().insert(SendAllowed);
        }
        return next.run(req).await;
    }
    (
        Status::UNAUTHORIZED,
        [(
            header::WWW_AUTHENTICATE,
            format!(
                "Bearer resource_metadata=\"{}/.well-known/oauth-protected-resource/mcp\"",
                a.issuer
            ),
        )],
        Json(json!({"error":"invalid_token"})),
    )
        .into_response()
}

#[derive(Deserialize)]
struct Authorization {
    client_id: String,
    redirect_uri: String,
    resource: String,
    state: String,
    code_challenge: String,
    code_challenge_method: String,
    response_type: String,
    scope: Option<String>,
}

async fn authorize(
    State(a): State<Arc<Auth>>,
    Query(p): Query<Authorization>,
) -> Result<Redirect, Status> {
    let ticket=update(&a.db,|db|{
        let allowed=a.client(db,&p.client_id)?;
        ensure!(p.response_type=="code"&&p.resource==a.resource&&p.redirect_uri==a.settings.callback&&!p.state.is_empty(),"Invalid authorization");
        ensure!(p.code_challenge_method=="S256"&&p.code_challenge.len()==43&&config::safe_id(&p.code_challenge),"Invalid PKCE");
        let scopes=match &p.scope{Some(s)=>check_scope(s,&allowed)?,None=>allowed};
        limit(db,"pending",100)?;
        save(db,"pending",now()+300.,&json!({"client_id":p.client_id,"code_challenge":p.code_challenge,"resource":p.resource,"scopes":scopes,"state":p.state,"implicit":p.scope.is_none(),"redirect_uri":p.redirect_uri}))
    }).map_err(|_|Status::BAD_REQUEST)?;
    Ok(Redirect::to(&format!("{}/approve/{ticket}", a.issuer)))
}

async fn form(
    State(a): State<Arc<Auth>>,
    Segment(ticket): Segment<String>,
) -> Result<Response, Status> {
    let data = open(&a.db)
        .and_then(|db| lookup(&db, "pending", &ticket))
        .map_err(|_| Status::FORBIDDEN)?;
    let rights = match (
        data["scopes"]
            .as_array()
            .is_some_and(|v| v.iter().any(|k| k == "send")),
        data["implicit"] == true,
    ) {
        (true, true) => "화면 읽기 · 전송용 코드로 승인하면 기존 대화에 작업 지시도 전송",
        (true, false) => "화면 읽기 및 기존 대화에 작업 지시 전송",
        _ => "화면 읽기",
    };
    let page = Html(format!(
        r#"<!doctype html><html lang="ko"><meta charset="utf-8"><title>Herdr MCP</title>
    <h1>Herdr MCP 연결 승인</h1><p>{}</p><p>{rights}</p>
    <p>직접 시작한 연결에만 맥에서 발급한 5분짜리 코드를 입력하세요.</p>
    <form method="post"><input type="password" name="key" autocomplete="off" required>
    <button>승인</button></form></html>"#,
        a.settings.callback
    ));
    Ok((
        [
            (header::REFERRER_POLICY, "same-origin"),
            (
                header::CONTENT_SECURITY_POLICY,
                "default-src 'none'; frame-ancestors 'none'; base-uri 'none'",
            ),
        ],
        page,
    )
        .into_response())
}

#[derive(Deserialize)]
struct Pair {
    key: String,
}

async fn approve(
    State(a): State<Arc<Auth>>,
    Segment(ticket): Segment<String>,
    headers: HeaderMap,
    Form(form): Form<Pair>,
) -> Result<Redirect, Status> {
    if headers.get(header::ORIGIN).and_then(|h| h.to_str().ok()) != Some(&a.issuer) {
        return Err(Status::FORBIDDEN);
    }
    let redirect = update(&a.db, |db| {
        let mut data = consume(db, "pending", &ticket)?;
        let approval = consume(db, "pair", &form.key)?;
        ensure!(
            data["resource"] == a.resource && data["redirect_uri"] == a.settings.callback,
            "Wrong client"
        );
        if approval["send"] != true {
            ensure!(
                data["implicit"] == true || !scope_list(&data)?.iter().any(|k| k == "send"),
                "Forbidden"
            );
            data["scopes"] = json!(["read"]);
        }
        let fields = data.as_object_mut().context("Invalid ticket")?;
        fields.remove("implicit");
        let state = fields.remove("state").context("Missing state")?;
        db.execute(
            "DELETE FROM grants WHERE kind IN ('code','refresh','access')",
            [],
        )?;
        let code = save(db, "code", now() + 60., &data)?;
        let mut url = url::Url::parse(&a.settings.callback)?;
        url.query_pairs_mut()
            .append_pair("code", &code)
            .append_pair("state", state.as_str().context("Invalid state")?);
        Ok(url)
    })
    .map_err(|_| Status::FORBIDDEN)?;
    Ok(Redirect::to(redirect.as_str()))
}

#[derive(Deserialize)]
struct Exchange {
    client_id: String,
    grant_type: String,
    resource: String,
    code: Option<String>,
    refresh_token: Option<String>,
    scope: Option<String>,
    code_verifier: Option<String>,
    redirect_uri: Option<String>,
}

fn error(status: Status, name: &str) -> Response {
    (status, Json(json!({"error":name}))).into_response()
}

async fn token(State(a): State<Arc<Auth>>, Form(p): Form<Exchange>) -> Response {
    if p.resource != a.resource {
        return error(Status::BAD_REQUEST, "invalid_target");
    }
    if open(&a.db)
        .and_then(|db| a.client(&db, &p.client_id))
        .is_err()
    {
        return error(Status::UNAUTHORIZED, "invalid_client");
    }
    let result = update(&a.db, |db| {
        if p.grant_type == "refresh_token" {
            let data = consume(
                db,
                "refresh",
                p.refresh_token
                    .as_deref()
                    .context("Missing refresh token")?,
            )?;
            ensure!(
                data["client_id"] == p.client_id && data["resource"] == a.resource,
                "Wrong grant"
            );
            let allowed = scope_list(&data)?;
            let scopes = match p.scope {
                Some(ref s) => check_scope(s, &allowed)?,
                None => allowed,
            };
            ensure!(
                data["expires_at"]
                    .as_i64()
                    .is_some_and(|expiry| expiry > now() as i64),
                "Expired refresh token"
            );
            return issue(db, &p.client_id, &a.resource, &scopes);
        }
        ensure!(p.grant_type == "authorization_code", "Invalid grant");
        let data = consume(db, "code", p.code.as_deref().context("Missing code")?)?;
        ensure!(
            data["client_id"] == p.client_id && data["resource"] == a.resource,
            "Wrong grant"
        );
        let verifier = p.code_verifier.context("Missing verifier")?;
        ensure!(
            (43..=128).contains(&verifier.len())
                && verifier
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"-._~".contains(&b)),
            "Invalid verifier"
        );
        let challenge = URL_SAFE_NO_PAD.encode(Sha256::digest(verifier));
        ensure!(
            data["code_challenge"] == challenge
                && p.redirect_uri.as_deref() == Some(a.settings.callback.as_str())
                && data["redirect_uri"] == a.settings.callback,
            "Invalid code"
        );
        issue(db, &p.client_id, &a.resource, &scope_list(&data)?)
    });
    match result {
        Ok(v) => Json(v).into_response(),
        Err(_) => error(Status::BAD_REQUEST, "invalid_grant"),
    }
}

#[derive(Deserialize)]
struct Registration {
    redirect_uris: Vec<String>,
    grant_types: Option<Vec<String>>,
    response_types: Option<Vec<String>>,
    token_endpoint_auth_method: String,
    scope: Option<String>,
}

async fn register(State(a): State<Arc<Auth>>, Json(p): Json<Registration>) -> Response {
    if p.redirect_uris != std::slice::from_ref(&a.settings.callback) {
        return error(Status::BAD_REQUEST, "invalid_redirect_uri");
    }
    let result = update(&a.db, |db| {
        ensure!(
            p.token_endpoint_auth_method == "none"
                && p.response_types.is_none_or(|v| v == ["code"])
                && p.grant_types
                    .is_none_or(|v| v.iter().any(|s| s == "authorization_code")
                        && v.iter().any(|s| s == "refresh_token")),
            "Invalid client"
        );
        limit(db, "client", 256)?;
        let scope = scopes(p.scope.as_deref().unwrap_or("read send"))?.join(" ");
        let client = save(db, "client", now() + 31. * 86400., &json!({"scope":scope}))?;
        Ok(
            json!({"client_id":client,"client_id_issued_at":now() as u64,"redirect_uris":p.redirect_uris,"token_endpoint_auth_method":"none","grant_types":["authorization_code","refresh_token"],"response_types":["code"],"scope":scope}),
        )
    });
    match result {
        Ok(data) => (Status::CREATED, Json(data)).into_response(),
        Err(_) => error(Status::BAD_REQUEST, "invalid_client_metadata"),
    }
}
