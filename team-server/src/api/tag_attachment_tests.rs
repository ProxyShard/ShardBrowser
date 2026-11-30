use super::*;

fn profile_with_tags(name: &str, data: &[u8], tags: &[&str]) -> Value {
    let mut body = profile_json(name, "Ads", data);
    body["card"] = json!({ "notes": name, "tags": tags });
    body
}

#[tokio::test]
async fn a_tag_deleted_after_reading_a_team_profile_cannot_be_newly_attached() {
    let st = state();
    let admin = admin(&st);
    let (_, editor) = member(&st, "Editor", everything()).await;
    let (_, teammate) = member(&st, "Teammate", everything()).await;
    let profile = "/profiles/p-tag-attachment";

    for id in ["retired", "candidate", "kept"] {
        let body = json!({ "name": id, "data": STANDARD.encode(b"{}") });
        let (status, _) = answer(&st, ask("PUT", &format!("/items/tag/{id}"), &admin), Some(body)).await;
        assert_eq!(status, StatusCode::CREATED);
    }
    let initial = profile_with_tags("Before", b"earlier settings", &["retired", "kept"]);
    assert_eq!(
        answer(&st, ask("PUT", profile, &admin), Some(initial)).await.0,
        StatusCode::CREATED
    );
    let get = || ask("GET", profile, &editor);
    let (status, before) = answer(&st, get(), None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(before["card"]["tags"], json!(["retired", "kept"]));
    let revision = before["revision"].as_u64().unwrap();

    // The teammate's deletion has committed, but a tag deletion does not move the profile revision.
    for id in ["retired", "candidate"] {
        let (status, _) = answer(&st, ask("DELETE", &format!("/items/tag/{id}"), &teammate), None).await;
        assert_eq!(status, StatusCode::NO_CONTENT);
    }
    assert_eq!(answer(&st, get(), None).await, (StatusCode::OK, before.clone()));

    let put = || ask("PUT", profile, &editor);
    let bad_tag = json!({ "code": "bad_tag", "error": "one or more tags are no longer available" });
    let attempted = profile_with_tags(
        "Rejected edit",
        b"uncommitted settings",
        &["retired", "kept", "candidate"],
    );
    assert_eq!(
        answer(&st, put(), Some(based_on(attempted, revision))).await,
        (StatusCode::BAD_REQUEST, bad_tag.clone()),
    );
    assert_eq!(answer(&st, get(), None).await, (StatusCode::OK, before));

    let retained = profile_with_tags("Renamed", b"updated settings", &["retired", "kept"]);
    assert_eq!(
        answer(&st, put(), Some(based_on(retained, revision))).await.0,
        StatusCode::OK
    );
    let (status, retained) = answer(&st, get(), None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(retained["revision"], revision + 1);
    assert_eq!(retained["name"], "Renamed");
    assert_eq!(retained["card"]["tags"], json!(["retired", "kept"]));
    assert_eq!(retained["data"], STANDARD.encode(b"updated settings"));

    let trimmed = profile_with_tags("Renamed", b"updated settings", &["kept"]);
    assert_eq!(
        answer(&st, put(), Some(based_on(trimmed, revision + 1))).await.0,
        StatusCode::OK
    );
    let readded = profile_with_tags("Renamed", b"updated settings", &["kept", "retired"]);
    assert_eq!(
        answer(&st, put(), Some(based_on(readded, revision + 2))).await,
        (StatusCode::BAD_REQUEST, bad_tag)
    );
    let (status, trimmed) = answer(&st, get(), None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(trimmed["card"]["tags"], json!(["kept"]));
    assert_eq!(trimmed["revision"], revision + 2);

    let restore = ask("POST", "/trash/candidate/restore?kind=tag", &admin);
    assert_eq!(answer(&st, restore, None).await.0, StatusCode::OK);
    let attached = profile_with_tags("Renamed", b"updated settings", &["kept", "candidate"]);
    assert_eq!(
        answer(&st, put(), Some(based_on(attached, revision + 2))).await.0,
        StatusCode::OK
    );
    let (status, attached) = answer(&st, get(), None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(attached["card"]["tags"], json!(["kept", "candidate"]));
    assert_eq!(attached["revision"], revision + 3);
}

#[tokio::test]
async fn a_personal_profile_may_still_name_a_tag_before_it_syncs() {
    let st = state();
    let (_, owner) = member(&st, "Owner", vec![]).await;
    let profile = "/me/profiles/p-own-tag-attachment";
    let put = || ask("PUT", profile, &owner);
    let initial = profile_with_tags("Before", b"earlier settings", &[]);
    assert_eq!(answer(&st, put(), Some(initial)).await.0, StatusCode::CREATED);

    let updated = profile_with_tags("After", b"new settings", &["not-synced-yet"]);
    assert_eq!(answer(&st, put(), Some(based_on(updated, 1))).await.0, StatusCode::OK);
    let (status, detail) = answer(&st, ask("GET", profile, &owner), None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(detail["card"]["tags"], json!(["not-synced-yet"]));
    assert_eq!(detail["revision"], 2);
}
