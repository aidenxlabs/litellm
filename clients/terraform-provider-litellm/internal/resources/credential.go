package resources

// The credential payload is a secret: it is sent on create and update, never read back, hidden from
// plan output and absent from the data source.
var credentialSpec = &Spec{
	TypeName:    "credential",
	Description: "A provider credential. `payload_json` is sensitive and is never read back from the gateway.",
	Path:        "/credentials",
	Update:      UpdatePatch,
	Attrs: []Attr{
		text("name", required, mutable),
		text("kind", required),
		object("payload_json", required, mutable, secretValue, wire("payload")),
		list("allowed_origins"),
		text("allowed_provider"),
		text("base_url", mutable, address, desc("The upstream address a new deployment with this credential is prefilled with; no call reads it. It needs `allowed_provider`. Clear it with `base_url = \"\"`. One apply changes only one of the name, the payload and the address.")),
		text("owner_org_id"),
	},
}
