pub mod auth;
pub mod camera;
pub mod config;
pub mod error;
pub mod flow;
pub mod mjpeg;
pub mod panel;
pub mod panel_canvas;
pub mod pi_stats;
pub mod telemetry;

use auth::{Auth, Identity};
use axum::{
    Json, Router,
    extract::{Path, State},
    http::{HeaderMap, HeaderValue},
    middleware,
    response::Response,
    routing::{delete, get, post, put},
};
use camera::CameraService;
use config::Config;
use error::ApiError;
use std::sync::Arc;
use telemetry::PanelUpdate;
use tokio::sync::{Semaphore, watch};

pub struct App {
    auth: Arc<Auth>,
    camera: CameraService,
    panel: watch::Receiver<PanelUpdate>,
    auth_admission: Semaphore,
    compute: Option<Arc<flow::Compute>>,
}
impl App {
    pub fn new(config: &Config, panel: watch::Receiver<PanelUpdate>) -> Result<Arc<Self>, String> {
        Ok(Arc::new(Self {
            auth: Arc::new(Auth::new(config.auth.clone()).map_err(|e| e.to_string())?),
            camera: CameraService::new(config),
            panel,
            auth_admission: Semaphore::new(32),
            compute: config.compute.clone().map(flow::Compute::new).transpose()?,
        }))
    }
    pub fn start_capture(&self) {
        self.camera.start();
    }
    pub fn active_camera_viewers(&self) -> panel::ViewerCounter {
        let cameras = self.camera.cameras.values().cloned().collect::<Vec<_>>();
        Arc::new(move || {
            cameras
                .iter()
                .map(|c| c.active_consumers().min(u16::MAX as usize) as u16)
                .fold(0u16, u16::saturating_add)
        })
    }
    async fn identity(&self, headers: &HeaderMap) -> Result<Identity, ApiError> {
        let _permit = self
            .auth_admission
            .try_acquire()
            .map_err(|_| ApiError::busy("auth_capacity"))?;
        self.auth.authenticate(headers).await
    }
}
pub fn router(app: Arc<App>) -> Router {
    let json_routes=Router::new()
        .route("/health/live", get(|| async { Json(serde_json::json!({ "status": "alive", "apiVersion": "2", "service": "raspberry-gateway" })) }))
        .route("/api/v2/session", get(session))
        .route("/api/v2/cameras", get(cameras))
        .route("/api/v2/cameras/{id}/stream", get(stream))
        .route("/api/v2/cameras/{id}/snapshots", post(snapshot))
        .route("/api/v2/server/status", get(status))
        .route("/api/v2/intents",post(create_intent).get(history))
        .route("/api/v2/intents/{id}",get(intent_state))
        .route("/api/v2/intents/{id}/grant",post(grant))
        .route("/api/v2/intents/{id}/complete",post(complete))
        .route("/api/v2/intents/{id}/result-ticket",post(result_ticket))
        .route("/api/v2/intents/{id}/cancel",delete(cancel_intent))
        .layer(tower_http::limit::RequestBodyLimitLayer::new(16 * 1024));
    json_routes
        .merge(
            Router::new()
                .route("/api/v2/intents/{id}/content", put(content))
                .layer(tower_http::limit::RequestBodyLimitLayer::new(1024 * 1024)),
        )
        .layer(middleware::from_fn(
            |request: axum::extract::Request, next: middleware::Next| async move {
                let mut response = next.run(request).await;
                response.headers_mut().insert(
                    "cache-control",
                    HeaderValue::from_static("no-store, private"),
                );
                response.headers_mut().insert(
                    "x-content-type-options",
                    HeaderValue::from_static("nosniff"),
                );
                response
            },
        ))
        .with_state(app)
}
async fn session(
    State(app): State<Arc<App>>,
    headers: HeaderMap,
) -> Result<Json<serde_json::Value>, ApiError> {
    let identity = app.identity(&headers).await?;
    Ok(Json(
        serde_json::json!({ "account": identity.account, "authProvider": "google", "apiVersion": "2",
        "quotaTimezone": vietocr_contracts::QUOTA_TIMEZONE, "cameraSource": "raspberry", "cameras": app.camera.views(),
        "ocrAvailable": app.compute.is_some(), "resultsOrigin":app.compute.as_ref().map(|c|c.public_origin()) }),
    ))
}
impl App {
    fn compute(&self) -> Result<&Arc<flow::Compute>, ApiError> {
        self.compute
            .as_ref()
            .ok_or_else(|| ApiError::unavailable("compute_not_configured"))
    }
}
async fn create_intent(
    State(app): State<Arc<App>>,
    headers: HeaderMap,
    Json(body): Json<vietocr_contracts::ImageIntent>,
) -> Result<Json<serde_json::Value>, ApiError> {
    let identity = app.identity(&headers).await?;
    Ok(Json(app.compute()?.create(&identity, body).await?))
}
async fn history(
    State(app): State<Arc<App>>,
    headers: HeaderMap,
) -> Result<Json<serde_json::Value>, ApiError> {
    let identity = app.identity(&headers).await?;
    Ok(Json(app.compute()?.call("history",serde_json::json!({"userId":identity.claims.sub,"sessionId":identity.claims.session_id})).await?))
}
async fn do_command(
    app: Arc<App>,
    id: uuid::Uuid,
    headers: HeaderMap,
    body: flow::Command,
    action: &str,
) -> Result<Json<serde_json::Value>, ApiError> {
    let identity = app.identity(&headers).await?;
    Ok(Json(
        app.compute()?.command(id, action, &identity, body).await?,
    ))
}
async fn intent_state(
    State(app): State<Arc<App>>,
    Path(id): Path<uuid::Uuid>,
    headers: HeaderMap,
) -> Result<Json<serde_json::Value>, ApiError> {
    do_command(app, id, headers, flow::Command::default(), "state").await
}
async fn grant(
    State(app): State<Arc<App>>,
    Path(id): Path<uuid::Uuid>,
    headers: HeaderMap,
    Json(body): Json<flow::Command>,
) -> Result<Json<serde_json::Value>, ApiError> {
    do_command(app, id, headers, body, "grant").await
}
async fn complete(
    State(app): State<Arc<App>>,
    Path(id): Path<uuid::Uuid>,
    headers: HeaderMap,
    Json(body): Json<flow::Command>,
) -> Result<Json<serde_json::Value>, ApiError> {
    do_command(app, id, headers, body, "complete").await
}
async fn result_ticket(
    State(app): State<Arc<App>>,
    Path(id): Path<uuid::Uuid>,
    headers: HeaderMap,
    Json(body): Json<flow::Command>,
) -> Result<Json<serde_json::Value>, ApiError> {
    do_command(app, id, headers, body, "result-ticket").await
}
async fn cancel_intent(
    State(app): State<Arc<App>>,
    Path(id): Path<uuid::Uuid>,
    headers: HeaderMap,
    Json(body): Json<flow::Command>,
) -> Result<Json<serde_json::Value>, ApiError> {
    do_command(app, id, headers, body, "cancel").await
}
async fn content(
    State(app): State<Arc<App>>,
    Path(id): Path<uuid::Uuid>,
    headers: HeaderMap,
    body: axum::body::Body,
) -> Result<Json<serde_json::Value>, ApiError> {
    let identity = app.identity(&headers).await?;
    Ok(Json(
        app.compute()?.content(id, &identity, headers, body).await?,
    ))
}
async fn cameras(
    State(app): State<Arc<App>>,
    headers: HeaderMap,
) -> Result<Json<Vec<camera::CameraView>>, ApiError> {
    app.identity(&headers).await?;
    Ok(Json(app.camera.views()))
}
async fn stream(
    State(app): State<Arc<App>>,
    Path(id): Path<String>,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    let identity = app.identity(&headers).await?;
    app.camera
        .stream(app.camera.camera(&id)?, app.auth.clone(), identity)
}
async fn snapshot(
    State(app): State<Arc<App>>,
    Path(id): Path<String>,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    let identity = app.identity(&headers).await?;
    app.camera
        .snapshot(app.camera.camera(&id)?, &identity)
        .await
}
async fn status(
    State(app): State<Arc<App>>,
    headers: HeaderMap,
) -> Result<Json<PanelUpdate>, ApiError> {
    app.identity(&headers).await?;
    Ok(Json(app.panel.borrow().clone()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::{
        body::Body,
        http::{Request, StatusCode},
    };
    use tower::ServiceExt;
    #[tokio::test]
    async fn health_needs_no_auth_but_camera_status_and_session_fail_closed() {
        let (_, rx) = watch::channel(PanelUpdate::default());
        let app = App::new(&Config::default(), rx).unwrap();
        let routes = router(app);
        for path in [
            "/api/v2/cameras",
            "/api/v2/server/status",
            "/api/v2/session",
            "/api/v2/cameras/desk/stream",
        ] {
            let response = routes
                .clone()
                .oneshot(Request::builder().uri(path).body(Body::empty()).unwrap())
                .await
                .unwrap();
            assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
            assert_eq!(
                response.headers().get("cache-control").unwrap(),
                "no-store, private"
            );
        }
        let response = routes
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/api/v2/cameras/desk/snapshots")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
        let response = routes
            .oneshot(
                Request::builder()
                    .uri("/health/live")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
    }
    #[tokio::test]
    async fn permanent_api_key_or_query_token_cannot_open_camera() {
        let (_, rx) = watch::channel(PanelUpdate::default());
        let app = App::new(&Config::default(), rx).unwrap();
        let response = router(app)
            .oneshot(
                Request::builder()
                    .uri("/api/v2/cameras?token=not-a-credential")
                    .header("authorization", "Bearer voc_this_is_a_legacy_key_1234567")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
    }
}
