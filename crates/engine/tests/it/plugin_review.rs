use craft_plugin_review::{
    SDK_PIN,
    glow::{Package, ReceiptComparison, SCHEMA_ID},
};
use filmcraft_engine::Session;

#[test]
fn plugin_review_is_session_local_and_stays_disabled_after_a_match() {
    let package = Package::encode("org.example.glow", [0, 1, 0], SDK_PIN, &["exact", "EC255", "PC255"]).unwrap();
    let line = format!("{} {SCHEMA_ID}", package.digest());
    let mut session = Session::default();

    assert!(session.compare_plugin_review_receipt(&line).is_err());
    let imported = session.import_plugin_for_review(package.bytes()).unwrap();
    assert_eq!(imported.id, package.id());
    assert!(!imported.enabled);

    let compared = session.compare_plugin_review_receipt(&line).unwrap();
    assert_eq!(compared.comparison, Some(ReceiptComparison::Match));
    assert!(!compared.enabled);
    assert_eq!(session.plugin_review_status(), Some(compared));
    assert!(Session::default().plugin_review_status().is_none());

    session.clear_plugin_review();
    assert!(session.plugin_review_status().is_none());
}
