use super::*;

const PROFILE: &str = "p-detail-snapshot";
const PROXY: &str = "x-detail-snapshot";
const READER_DEVICE: &str = "reader-device";
const WRITER_DEVICE: &str = "writer-device";

#[tokio::test]
async fn a_profile_detail_read_rechecks_a_previously_authenticated_reader() {
    let st = state();
    let (id, token) = member(&st, "Reader", everything()).await;
    st.store
        .put_profile(PROFILE, "Profile", "", b"settings", ADMIN_ID)
        .unwrap();
    let caller = require_member(&st, &hdr(&token)).unwrap();
    let reader = caller.reader();
    let replacement = auth::new_member_token();
    st.store
        .reissue_token(&id, &auth::token_hash(&replacement))
        .unwrap()
        .unwrap();

    let result = st.store.profile_detail(TEAM, PROFILE, reader, |_, _| {
        panic!("a replaced reader must not reach authorization")
    });
    assert!(matches!(result.unwrap(), Err(Refusal::TokenReplaced)));
}

struct ProfileVersion {
    name: &'static str,
    folder: &'static str,
    notes: &'static str,
    color: &'static str,
    data: &'static [u8],
}

impl ProfileVersion {
    fn card(&self) -> Card {
        Card {
            notes: self.notes.into(),
            color: self.color.into(),
            ..Default::default()
        }
    }

    fn body(&self) -> Value {
        let mut body = profile_json(self.name, self.folder, self.data);
        body["card"] = json!(self.card());
        body
    }

    fn assert_detail(&self, detail: &Value, revision: u64) {
        assert_eq!(detail["id"], PROFILE);
        assert_eq!(detail["name"], self.name);
        assert_eq!(detail["folder"], self.folder);
        assert_eq!(detail["revision"], revision);
        assert_eq!(detail["card"], json!(self.card()));
        assert_eq!(STANDARD.decode(detail["data"].as_str().unwrap()).unwrap(), self.data);
    }
}

const PROFILE_BEFORE: ProfileVersion = ProfileVersion {
    name: "Earlier profile",
    folder: "Earlier folder",
    notes: "Earlier notes",
    color: "green",
    data: br#"{"version":"before"}"#,
};
const PROFILE_AFTER: ProfileVersion = ProfileVersion {
    name: "Updated profile",
    folder: "Updated folder",
    notes: "Updated notes",
    color: "blue",
    data: br#"{"version":"after"}"#,
};

async fn read_profile_during_commit(st: &AppState, space: &str, uri: &str, reader: &str, writer: String) {
    let put = on(ask("PUT", uri, reader), READER_DEVICE, "Reader");
    assert_eq!(
        answer(st, put, Some(PROFILE_BEFORE.body())).await.0,
        StatusCode::CREATED
    );

    let store = Arc::downgrade(&st.store);
    let space = space.to_owned();
    st.store.after_detail_read(move || {
        let store = store.upgrade().unwrap();
        let card = PROFILE_AFTER.card();
        let change = ProfileFields {
            name: PROFILE_AFTER.name,
            folder: PROFILE_AFTER.folder,
            data: PROFILE_AFTER.data,
            card: Some(&card),
            created_at: None,
        };
        let writer = Writer {
            member_id: &writer,
            device_id: Some(WRITER_DEVICE),
        };
        let saved = store
            .put_profile_with(&space, PROFILE, &change, writer, Some(1), |standing, _, _| {
                still_on(standing)
            })
            .unwrap()
            .unwrap();
        assert_eq!(saved.revision, 2);
    });

    let get = || on(ask("GET", uri, reader), READER_DEVICE, "Reader");
    let (status, detail) = answer(st, get(), None).await;
    assert_eq!(status, StatusCode::OK);
    PROFILE_BEFORE.assert_detail(&detail, 1);
    assert_eq!(
        st.store.profile_meta(PROFILE).unwrap().unwrap().0.revision,
        2,
        "the save committed inside the read"
    );

    let (status, detail) = answer(st, get(), None).await;
    assert_eq!(status, StatusCode::OK);
    PROFILE_AFTER.assert_detail(&detail, 2);
}

#[tokio::test]
async fn team_profile_detail_uses_one_revision_during_a_teammate_save() {
    let st = state();
    let (_, reader) = member(&st, "Profile reader", everything()).await;
    let (writer, _) = member(&st, "Profile editor", everything()).await;
    let uri = format!("/profiles/{PROFILE}");
    read_profile_during_commit(&st, TEAM, &uri, &reader, writer).await;
}

#[tokio::test]
async fn personal_profile_detail_uses_one_revision_during_a_save_on_another_device() {
    let st = state();
    let (writer, reader) = member(&st, "Profile owner", vec![]).await;
    let (_, other_member) = member(&st, "Another member", everything()).await;
    let uri = format!("/me/profiles/{PROFILE}");
    read_profile_during_commit(&st, &personal_space(&writer), &uri, &reader, writer).await;

    let absent = format!("{uri}-missing");
    let missing = answer(&st, ask("GET", &absent, &other_member), None).await;
    assert_eq!(missing.0, StatusCode::NOT_FOUND);
    assert_eq!(answer(&st, ask("GET", &uri, &other_member), None).await, missing);
}

struct ProxyVersion {
    name: &'static str,
    kind: &'static str,
    country: &'static str,
    data: &'static [u8],
}

impl ProxyVersion {
    fn body(&self) -> Value {
        json!({ "name": self.name, "kind": self.kind, "country": self.country, "data": STANDARD.encode(self.data) })
    }

    fn assert_detail(&self, detail: &Value, revision: u64) {
        assert_eq!(detail["id"], PROXY);
        assert_eq!(detail["name"], self.name);
        assert_eq!(detail["kind"], self.kind);
        assert_eq!(detail["country"], self.country);
        assert_eq!(detail["revision"], revision);
        assert_eq!(STANDARD.decode(detail["data"].as_str().unwrap()).unwrap(), self.data);
    }
}

const PROXY_BEFORE: ProxyVersion = ProxyVersion {
    name: "Earlier proxy",
    kind: "socks5",
    country: "JP",
    data: b"before.example:1080",
};
const PROXY_AFTER: ProxyVersion = ProxyVersion {
    name: "Updated proxy",
    kind: "http",
    country: "GB",
    data: b"after.example:8080",
};

async fn read_proxy_during_commit(st: &AppState, space: &str, uri: &str, reader: &str, writer: String) {
    let put = on(ask("PUT", uri, reader), READER_DEVICE, "Reader");
    assert_eq!(answer(st, put, Some(PROXY_BEFORE.body())).await.0, StatusCode::CREATED);

    let store = Arc::downgrade(&st.store);
    let space = space.to_owned();
    st.store.after_detail_read(move || {
        let store = store.upgrade().unwrap();
        let change = ProxyFields {
            name: PROXY_AFTER.name,
            kind: PROXY_AFTER.kind,
            country: PROXY_AFTER.country,
            data: PROXY_AFTER.data,
        };
        let writer = Writer {
            member_id: &writer,
            device_id: Some(WRITER_DEVICE),
        };
        let saved = store
            .put_proxy_with(&space, PROXY, &change, writer, Some(1), |standing, _, _| {
                still_on(standing)
            })
            .unwrap()
            .unwrap();
        assert_eq!(saved.revision, 2);
    });

    let get = || on(ask("GET", uri, reader), READER_DEVICE, "Reader");
    let (status, detail) = answer(st, get(), None).await;
    assert_eq!(status, StatusCode::OK);
    PROXY_BEFORE.assert_detail(&detail, 1);
    assert_eq!(
        st.store.proxy_meta(PROXY).unwrap().unwrap().0.revision,
        2,
        "the save committed inside the read"
    );

    let (status, detail) = answer(st, get(), None).await;
    assert_eq!(status, StatusCode::OK);
    PROXY_AFTER.assert_detail(&detail, 2);
}

#[tokio::test]
async fn team_proxy_detail_uses_one_revision_during_a_teammate_save() {
    let st = state();
    let (_, reader) = member(&st, "Proxy reader", everything()).await;
    let (writer, _) = member(&st, "Proxy editor", everything()).await;
    let uri = format!("/proxies/{PROXY}");
    read_proxy_during_commit(&st, TEAM, &uri, &reader, writer).await;
}

#[tokio::test]
async fn personal_proxy_detail_uses_one_revision_during_a_save_on_another_device() {
    let st = state();
    let (writer, reader) = member(&st, "Proxy owner", vec![]).await;
    let (_, other_member) = member(&st, "Another member", everything()).await;
    let uri = format!("/me/proxies/{PROXY}");
    read_proxy_during_commit(&st, &personal_space(&writer), &uri, &reader, writer).await;

    let absent = format!("{uri}-missing");
    let missing = answer(&st, ask("GET", &absent, &other_member), None).await;
    assert_eq!(missing.0, StatusCode::NOT_FOUND);
    assert_eq!(answer(&st, ask("GET", &uri, &other_member), None).await, missing);
}
