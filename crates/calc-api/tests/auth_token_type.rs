mod support;

#[tokio::test]
async fn calc_verifier_accepts_access_token_and_rejects_same_audience_id_token() {
    let accounts = support::MockAccounts::start().await;
    let verifier = calc_api::accounts::Accounts::new(&accounts.url, &accounts.url, "calc", "", true).unwrap();
    let uuid = uuid::Uuid::new_v4();
    assert!(verifier.verify(&accounts.mint(uuid, "c:example", "carbon")).await.is_ok());
    assert!(verifier.verify(&accounts.mint_id_token(uuid)).await.is_err());
}
