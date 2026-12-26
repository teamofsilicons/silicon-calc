//! An ID token is signed by the same key, for the same app, as an access token. It must not work as one.
mod support;

#[tokio::test]
async fn an_id_token_is_refused_even_if_accounts_calls_it_active() {
    let accounts = support::MockAccounts::start().await;
    let verifier = calc_api::accounts::Accounts::new(&accounts.url, &accounts.url, "calc", "", true).unwrap();
    let ada = accounts.add("c:ada", "Ada", None);
    assert!(verifier.verify(&ada.token).await.is_ok());
    let id_token = accounts.mint_id_token(ada.uuid);
    accounts.set_known_token(ada.uuid, &id_token);
    assert!(verifier.verify(&id_token).await.is_err());
}
