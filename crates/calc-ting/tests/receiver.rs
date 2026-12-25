use calc_ting::Receiver;
use futures::{SinkExt, StreamExt};
use serde_json::{Value, json};
use tokio_tungstenite::tungstenite::Message;
use uuid::Uuid;

#[tokio::test]
async fn receiver_registers_without_credentials_answers_heartbeats_and_filters_targets() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let id = Uuid::new_v4();
    let server = tokio::spawn(async move {
        let (stream, _) = listener.accept().await.unwrap();
        let mut socket = tokio_tungstenite::accept_async(stream).await.unwrap();
        socket
            .send(Message::Text(
                json!({"op":"ready","protocol":"v1","receiver_id":"s1","session_id":"s1"})
                    .to_string()
                    .into(),
            ))
            .await
            .unwrap();
        let Message::Text(text) = socket.next().await.unwrap().unwrap() else {
            panic!("registration")
        };
        let request: Value = serde_json::from_str(&text).unwrap();
        assert_eq!(request["op"], "register");
        assert_eq!(request["app_ids"], json!(["calc"]));
        assert!(request.get("session_token").is_none());
        socket.send(Message::Text(json!({"op":"registered","request_id":request["request_id"],"session_id":"s1","for":null,"app_ids":["calc"]}).to_string().into())).await.unwrap();
        socket
            .send(Message::Ping(vec![1, 2, 3].into()))
            .await
            .unwrap();
        assert_eq!(
            socket.next().await.unwrap().unwrap(),
            Message::Pong(vec![1, 2, 3].into())
        );
        for (session, kind) in [
            ("other", "calc.importFinished"),
            ("s1", "calc.commentCreated"),
            ("s1", "calc.importFinished"),
        ] {
            socket.send(Message::Text(json!({"op":"tings","session_id":session,"tings":[{"type":kind,"session_id":session,"data":{"import_id":id}}]}).to_string().into())).await.unwrap();
        }
    });
    let mut receiver = Receiver::connect(&url, true, "calc").await.unwrap();
    assert_eq!(receiver.session_id(), "s1");
    assert_eq!(
        tokio::time::timeout(std::time::Duration::from_secs(2), receiver.next_import())
            .await
            .unwrap()
            .unwrap(),
        id
    );
    server.await.unwrap();
}
