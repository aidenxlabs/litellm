use litellm_domain::ids::IdError;
use litellm_domain::managed::ManagedId;
use ulid::Ulid;

#[test]
fn managed_ids_from_production_generator_are_random_and_carry_no_provider_info() {
    let a = ManagedId::generate("file", Ulid::new()).unwrap();
    let b = ManagedId::generate("file", Ulid::new()).unwrap();
    assert_ne!(a, b);
    assert_eq!(a.prefix(), "file");
    let (head, tail) = a.as_str().split_once("-lgw_").unwrap();
    assert_eq!(head, "file");
    assert_eq!(tail.len(), 26);
    assert_eq!(ManagedId::parse(a.as_str()).unwrap(), a);
}

#[test]
fn only_the_canonical_spelling_of_an_id_parses() {
    let ulid = Ulid::new();
    let id = ManagedId::generate("vs", ulid).unwrap();
    let lowered = id.as_str().to_lowercase();
    assert_eq!(
        ManagedId::parse(&lowered),
        Err(IdError::InvalidUlid),
        "{lowered}"
    );
    let no_infix = IdError::MissingPrefix { expected: "-lgw_" };
    let bad_prefix = IdError::MissingPrefix {
        expected: "[a-z]{1,16}",
    };
    for (forged, expected) in [
        ("", no_infix.clone()),
        ("file-lgw_", IdError::InvalidUlid),
        ("file-lgw_not-a-ulid", IdError::InvalidUlid),
        ("-lgw_01ARZ3NDEKTSV4RRFFQ69G5FAV", bad_prefix.clone()),
        ("FILE-lgw_01ARZ3NDEKTSV4RRFFQ69G5FAV", bad_prefix.clone()),
        ("file_01ARZ3NDEKTSV4RRFFQ69G5FAV", no_infix.clone()),
        ("file-lgw_01ARZ3NDEKTSV4RRFFQ69G5FAVX", IdError::InvalidUlid),
        ("file-abc123", no_infix),
    ] {
        assert_eq!(ManagedId::parse(forged), Err(expected), "{forged}");
    }
    assert_eq!(ManagedId::generate("Bad", ulid), Err(bad_prefix.clone()));
    assert_eq!(ManagedId::generate("", ulid), Err(bad_prefix));
}
