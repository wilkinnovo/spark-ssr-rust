use serde_json::json;
use spark_ssr_html_rust::{MiddlewareAction, NativeRegistry, Result, serve};
use std::{env, path::PathBuf};

#[tokio::main]
async fn main() -> Result<()> {
    let root = env::args_os()
        .nth(1)
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("examples/native"));
    let mut registered = NativeRegistry::default();
    registered.add_source("runtime", |_| {
        Ok(json!({ "message": "This value came from optional native Rust." }))
    })?;
    registered.add_action("counter", |tx, _| {
        Ok(tx.execute("UPDATE counter SET total = total + 1", [])?)
    })?;
    registered.add_middleware("protect", |req| {
        Ok(if req.path == "/blocked" {
            MiddlewareAction::Reject {
                status: 403,
                body: "Blocked by compiled middleware".into(),
            }
        } else if req.path == "/native-response" {
            MiddlewareAction::Respond {
                status: 200,
                body: "Native middleware response".into(),
                content_type: Some("text/plain; charset=utf-8".into()),
            }
        } else if req.path == "/" {
            MiddlewareAction::Headers(std::collections::BTreeMap::from([(
                "x-native-middleware".into(),
                "yes".into(),
            )]))
        } else {
            MiddlewareAction::Continue
        })
    })?;
    registered.add_job("record", |tx, job| {
        if job.event == "post" && job.path == Some("/api/poke") {
            tx.execute("UPDATE counter SET logged = logged + 1", [])?;
        }
        Ok(())
    })?;
    // Only the integration fixture opts into this provider. An actual app
    // would have its Rust callback verify an assertion with its IdP library.
    registered.add_auth_provider("fixture", |assertion| {
        Ok((assertion == "fixture-verified").then_some("local-test@example.invalid".into()))
    })?;
    // Portable native database hooks exercise the same declaration in both drivers.
    registered.add_db_source("counter_total", |db, input| {
        Ok(db
            .query(
                "SELECT total,logged FROM native_fixture WHERE id=1 LIMIT 1",
                input,
            )?
            .into_iter()
            .next()
            .unwrap_or_default())
    })?;
    registered.add_db_action("counter_db", |db, input| {
        db.execute("UPDATE native_fixture SET total=total+1 WHERE id=1", input)
    })?;
    registered.add_db_job("record-db", |db, _| {
        db.execute(
            "UPDATE native_fixture SET logged=logged+1 WHERE id=1",
            &Default::default(),
        )?;
        Ok(())
    })?;
    serve(root, registered).await
}
