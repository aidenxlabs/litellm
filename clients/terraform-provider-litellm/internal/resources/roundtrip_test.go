package resources

import (
	"context"
	"net/http"
	"reflect"
	"strings"
	"testing"

	"github.com/litellm/terraform-provider-litellm/internal/client"
	"github.com/litellm/terraform-provider-litellm/internal/fakegateway"
)

type roundtrip struct {
	spec   *Spec
	cfg    Values
	rename map[string]string
	update string
	to     Val
	coll   string
}

func (tc roundtrip) collection() string {
	if tc.coll != "" {
		return tc.coll
	}
	return strings.TrimPrefix(tc.spec.Path, "/")
}

func roundtrips() []roundtrip {
	return []roundtrip{
		{spec: organizationSpec, cfg: Values{"name": sv("acme")}, update: "name", to: sv("acme-2")},
		{spec: teamSpec, cfg: Values{"name": sv("core"), "org_id": sv("o1")}, update: "name", to: sv("core-2")},
		{spec: projectSpec, cfg: Values{"name": sv("p"), "team_id": sv("t1")}, update: "name", to: sv("p-2")},
		{spec: userSpec, cfg: Values{"email": sv("a@example.test")}, update: "email", to: sv("b@example.test")},
		{spec: serviceAccountSpec, cfg: Values{"name": sv("ci"), "role": sv("member"), "team_id": sv("t1")}, update: "role", to: sv("viewer")},
		{spec: tagSpec, cfg: Values{"name": sv("prod"), "org_id": sv("o1")}, update: "name", to: sv("prod-2")},
		{spec: limitPolicyTemplateSpec, cfg: Values{"name": sv("std"), "policy_json": jv(`{"rpm":10}`)}, update: "policy_json", to: jv(`{"rpm":20}`)},
		{spec: membershipSpec, coll: "organizations/o1/members", cfg: Values{"scope": sv("organization"), "scope_id": sv("o1"), "user_id": sv("u1"), "role": sv("member")}, update: "role", to: sv("org_admin")},
		{spec: modelGroupSpec, cfg: Values{"name": sv("gpt")}, update: "visibility", to: sv("public")},
		{spec: deploymentSpec, rename: map[string]string{"group_id": "model_group_id"}, cfg: Values{"group_id": sv("g1"), "provider": sv("openai"), "upstream_model": sv("gpt-4o"), "endpoint_json": jv(`{"base_url":"https://api.openai.com"}`)}, update: "upstream_model", to: sv("gpt-4o-mini")},
		{spec: priceOverrideSpec, cfg: Values{"key": sv("openai/gpt-4"), "price_json": jv(`{"input_cost_per_token":1}`)}, update: "price_json", to: jv(`{"input_cost_per_token":2}`)},
		{spec: credentialSpec, cfg: Values{"name": sv("openai"), "kind": sv("api_key"), "payload_json": jv(`{"api_key":"sk-live"}`)}, update: "name", to: sv("openai-2")},
		{spec: accessGroupSpec, cfg: Values{"name": sv("devs")}, update: "name", to: sv("devs-2")},
		{spec: jwtKeyMappingSpec, cfg: Values{"provider_id": sv("idp"), "claim_name": sv("team"), "claim_value": sv("a"), "key_id": sv("k1")}, update: "claim_value", to: sv("b")},
		{spec: mcpServerSpec, cfg: Values{"name": sv("docs"), "transport": sv("http"), "url": sv("https://mcp.example.test"), "auth_json": jv(`{"type":"none"}`)}, update: "url", to: sv("https://mcp2.example.test")},
		{spec: searchToolSpec, cfg: Values{"name": sv("web"), "provider": sv("tavily")}, update: "provider", to: sv("serper")},
		{spec: sandboxProfileSpec, cfg: Values{"name": sv("box")}, update: "image", to: sv("img:1")},
		{spec: sandboxToolSpec, cfg: Values{"name": sv("run"), "backend": sv("local"), "profile_id": sv("sp1")}, update: "enabled", to: bv(true)},
		{spec: integrationSpec, cfg: Values{"kind": sv("webhook"), "name": sv("hook"), "scope_json": jv(`{"type":"global"}`)}, update: "name", to: sv("hook-2")},
		{spec: guardrailSpec, cfg: Values{"name": sv("pii"), "driver": sv("regex"), "modes": lv("pre_call")}, update: "priority", to: iv(5)},
		{spec: policySpec, cfg: Values{"name": sv("base")}, update: "description", to: sv("the base policy")},
		{spec: policyAttachmentSpec, cfg: Values{"policy": sv("base")}, update: "priority", to: iv(3)},
		{spec: promptSpec, cfg: Values{"name": sv("greeting")}},
		{spec: agentSpec, cfg: Values{"name": sv("helper"), "backend_kind": sv("a2a"), "card_json": jv(`{"name":"helper"}`)}, update: "backend_url", to: sv("https://agent.example.test")},
		{spec: alertChannelSpec, cfg: Values{"kind": sv("slack")}, update: "active", to: bv(true)},
		{spec: routerProfileSpec, cfg: Values{"name": sv("smart"), "kind": sv("semantic"), "config_json": jv(`{"routes":[]}`)}, update: "default_target", to: sv("gpt")},
		{spec: alertRouteSpec, cfg: Values{"alert_type": sv("budget"), "channel_id": sv("c1"), "scope_json": jv(`{"type":"global"}`)}},
	}
}

func TestResourceCreateReadUpdateDeleteRoundtrip(t *testing.T) {
	for _, tc := range roundtrips() {
		t.Run(tc.spec.TypeName, func(t *testing.T) {
			g := fakegateway.New()
			defer g.Close()
			g.Rename[tc.collection()] = tc.rename
			r := newEngine(t, tc.spec, g)
			ctx := context.Background()

			vals, diags := r.create(ctx, planOf(tc.spec, tc.cfg))
			if diags.HasError() {
				t.Fatalf("create: %v", diags)
			}
			if vals["id"].S == "" || vals["id"].Null {
				t.Fatalf("no id: %+v", vals["id"])
			}
			for name, want := range tc.cfg {
				if !vals[name].equal(want) {
					t.Errorf("%s: state %+v, configured %+v", name, vals[name], want)
				}
			}
			for name, v := range vals {
				if v.Unknown {
					t.Errorf("%s is still unknown after create", name)
				}
			}
			posted := writes(g)[0]
			if posted.Method != http.MethodPost || posted.Header.Get("Idempotency-Key") == "" {
				t.Errorf("create sent %s with Idempotency-Key %q", posted.Method, posted.Header.Get("Idempotency-Key"))
			}

			if _, found, err := r.refresh(ctx, vals); err != nil || !found {
				t.Fatalf("read: found %v err %v", found, err)
			}

			current := vals
			if tc.spec.Update != UpdateNone {
				plan := cloneVals(vals)
				plan[tc.update] = tc.to
				updated, diags := r.update(ctx, plan, vals)
				if diags.HasError() {
					t.Fatalf("update: %v", diags)
				}
				if !updated[tc.update].equal(tc.to) {
					t.Errorf("after update %s is %+v, want %+v", tc.update, updated[tc.update], tc.to)
				}
				sent := writes(g)
				last := sent[len(sent)-1]
				wantMethod := http.MethodPatch
				if tc.spec.Update == UpdatePut {
					wantMethod = http.MethodPut
				}
				if last.Method != wantMethod {
					t.Errorf("update sent %s, want %s", last.Method, wantMethod)
				}
				wantMatch := ""
				if !tc.spec.NoIfMatch && !vals["version"].Null {
					wantMatch = client.QuoteVersion(vals["version"].I)
				}
				if got := last.Header.Get("If-Match"); got != wantMatch {
					t.Errorf("update sent If-Match %q, want %q", got, wantMatch)
				}
				current = updated
			}

			if err := r.remove(ctx, current); err != nil {
				t.Fatalf("delete: %v", err)
			}
			if _, found, err := r.refresh(ctx, current); err != nil || found {
				t.Fatalf("after delete: found %v err %v", found, err)
			}
		})
	}
}

func TestReadRemovesResourceFromStateWhenRemoteIs404(t *testing.T) {
	g := fakegateway.New()
	defer g.Close()
	r := newEngine(t, teamSpec, g)
	vals, diags := r.create(context.Background(), planOf(teamSpec, Values{"name": sv("core"), "org_id": sv("o1")}))
	if diags.HasError() {
		t.Fatal(diags)
	}
	g.Remove("teams", vals["id"].S)
	if _, found, err := r.refresh(context.Background(), vals); err != nil || found {
		t.Fatalf("found %v err %v", found, err)
	}
}

func TestImportByIDSetsVersion(t *testing.T) {
	g := fakegateway.New()
	defer g.Close()
	g.Put("teams", "t9", map[string]any{"name": "core", "org_id": "o1", "version": jsonNumber("4")})
	r := newEngine(t, teamSpec, g)
	imported := Values{}
	for _, a := range teamSpec.AllAttrs() {
		imported[a.Name] = Val{Null: true}
	}
	imported["id"] = sv("t9")
	got, found, err := r.refresh(context.Background(), imported)
	if err != nil || !found {
		t.Fatalf("found %v err %v", found, err)
	}
	if got["version"].I != 4 || got["name"].S != "core" || got["org_id"].S != "o1" {
		t.Fatalf("imported state %+v", got)
	}
}

func TestMembershipImportIDNamesScopeScopeIDAndMembership(t *testing.T) {
	parts, err := membershipSpec.ImportParse("team/t1/m7")
	if err != nil || parts["scope"] != "team" || parts["scope_id"] != "t1" || parts["id"] != "m7" {
		t.Fatalf("%v %v", parts, err)
	}
	for _, bad := range []string{"m7", "team/t1", "team//m7", "a/b/c/d"} {
		if _, err := membershipSpec.ImportParse(bad); err == nil {
			t.Errorf("%q accepted", bad)
		}
	}
	parts, err = priceOverrideSpec.ImportParse("o1|openai/gpt-4")
	if err != nil || parts["org_id"] != "o1" || parts["key"] != "openai/gpt-4" || parts["id"] != "openai/gpt-4" {
		t.Fatalf("%v %v", parts, err)
	}
}

func TestRoutingDefaultsIsASingletonPutWithTheReadVersionThatDestroyKeeps(t *testing.T) {
	g := fakegateway.New()
	defer g.Close()
	r := newEngine(t, routingDefaultsSpec, g)
	vals, diags := r.create(context.Background(), planOf(routingDefaultsSpec, Values{"value_json": jv(`{"strategy":"latency"}`)}))
	if diags.HasError() {
		t.Fatal(diags)
	}
	if vals["id"].S != "routing-defaults" {
		t.Fatalf("id %q", vals["id"].S)
	}
	put := writes(g)[0]
	if put.Method != http.MethodPut || put.Header.Get("If-Match") != `"1"` || put.Body["strategy"] != "latency" {
		t.Fatalf("sent %s If-Match %q body %v", put.Method, put.Header.Get("If-Match"), put.Body)
	}
}

// A field that can only be set after create must reach the gateway even when the gateway's view of
// the new resource does not carry it: the follow-up is judged from the gateway's answer, not the plan.
func TestCreateSendsFollowUpUpdateForSettingsTheViewDoesNotEcho(t *testing.T) {
	g := fakegateway.New()
	defer g.Close()
	r := newEngine(t, teamSpec, g)
	ctx := context.Background()
	vals, diags := r.create(ctx, planOf(teamSpec, Values{"name": sv("core"), "org_id": sv("o1"), "joinable": bv(true)}))
	if diags.HasError() {
		t.Fatal(diags)
	}
	var patch *fakegateway.Request
	for _, w := range writes(g) {
		w := w
		if w.Method == http.MethodPatch {
			patch = &w
		}
	}
	if patch == nil || patch.Body["joinable"] != true {
		t.Fatalf("the follow-up update with joinable was not sent: %+v", writes(g))
	}
	if patch.Header.Get("If-Match") != `"1"` {
		t.Fatalf("follow-up If-Match %q", patch.Header.Get("If-Match"))
	}
	held, _, err := r.viewOnly(ctx, vals)
	if err != nil {
		t.Fatal(err)
	}
	if !vals["joinable"].B || held["joinable"].Null || !held["joinable"].B {
		t.Fatalf("state %+v, gateway %+v", vals["joinable"], held["joinable"])
	}
}

func TestCreateWithASettingTheGatewayRefusesGivesADiagnosticAndNoClaimedSetting(t *testing.T) {
	g := fakegateway.New()
	defer g.Close()
	g.RejectPatch["teams"] = "joinable"
	r := newEngine(t, teamSpec, g)
	vals, diags := r.create(context.Background(), planOf(teamSpec, Values{"name": sv("core"), "org_id": sv("o1"), "joinable": bv(true)}))
	if !diags.HasError() {
		t.Fatal("a refused follow-up must be an error")
	}
	if vals == nil || vals["id"].Null || vals["id"].S == "" {
		t.Fatal("the created team's id must reach the state so it is not orphaned")
	}
	if !vals["joinable"].Null {
		t.Fatalf("the state claims joinable = %+v that the gateway refused", vals["joinable"])
	}
}

func TestCredentialAddressIsSetChangedAndCleared(t *testing.T) {
	g := fakegateway.New()
	defer g.Close()
	r := newEngine(t, credentialSpec, g)
	ctx := context.Background()
	configured := Values{"name": sv("azure"), "kind": sv("api_key"), "payload_json": jv(`{"api_key":"sk-live"}`), "allowed_origins": lv(), "base_url": sv("https://one.example.test")}

	vals, diags := r.create(ctx, planOf(credentialSpec, configured))
	if diags.HasError() {
		t.Fatal(diags)
	}
	// unchanged checks that the gateway's view leaves the state as configured, so the next plan of
	// that configuration changes nothing.
	unchanged := func(state Values, want string) {
		t.Helper()
		read, found, err := r.refresh(ctx, state)
		if err != nil || !found {
			t.Fatalf("read: found %v err %v", found, err)
		}
		if !read["base_url"].equal(sv(want)) {
			t.Fatalf("base_url in state is %+v, configured %q", read["base_url"], want)
		}
		next := cloneVals(configured)
		next["base_url"] = sv(want)
		if changed := plannedChanges(t, credentialSpec, next, read); len(changed) != 0 {
			t.Fatalf("the next plan changes %v", changed)
		}
	}
	sent := func() map[string]any {
		all := writes(g)
		return all[len(all)-1].Body
	}
	if got := sent()["base_url"]; got != "https://one.example.test" {
		t.Fatalf("create sent base_url %v", got)
	}
	unchanged(vals, "https://one.example.test")

	for _, next := range []struct {
		address string
		body    map[string]any
	}{
		{"https://two.example.test", map[string]any{"base_url": "https://two.example.test"}},
		{"", map[string]any{"base_url": nil}},
	} {
		plan := cloneVals(vals)
		plan["base_url"] = sv(next.address)
		updated, diags := r.update(ctx, plan, vals)
		if diags.HasError() {
			t.Fatal(diags)
		}
		if got := sent(); !reflect.DeepEqual(got, next.body) {
			t.Fatalf("update sent %v, want %v", got, next.body)
		}
		unchanged(updated, next.address)
		vals = updated
	}

	// The gateway answers with the URL it parsed; the configured spelling stays.
	for configured, returned := range map[string]string{
		"https://one.example.test":       "https://one.example.test/",
		"HTTPS://One.Example.test:443":   "https://one.example.test/",
		"http://one.example.test:80/v1":  "http://one.example.test/v1",
		"https://one.example.test:8443/": "https://one.example.test:8443/",
	} {
		g.Put("credentials", vals["id"].S, map[string]any{"name": "azure", "kind": "api_key", "base_url": returned})
		state := cloneVals(vals)
		state["base_url"] = sv(configured)
		unchanged(state, configured)
	}
	// Another URL replaces what the state holds.
	for _, other := range []string{"https://two.example.test/", "https://one.example.test/v1", "https://one.example.test:444/"} {
		g.Put("credentials", vals["id"].S, map[string]any{"name": "azure", "kind": "api_key", "base_url": other})
		state := cloneVals(vals)
		state["base_url"] = sv("https://one.example.test")
		read, _, err := r.refresh(ctx, state)
		if err != nil || !read["base_url"].equal(sv(other)) {
			t.Fatalf("state %+v (%v), want %q", read["base_url"], err, other)
		}
	}
}

func TestCredentialAddressLeftOutStaysOutOfTheNextPlan(t *testing.T) {
	g := fakegateway.New()
	defer g.Close()
	r := newEngine(t, credentialSpec, g)
	ctx := context.Background()
	configured := Values{"name": sv("azure"), "kind": sv("api_key"), "payload_json": jv(`{"api_key":"sk-live"}`), "allowed_origins": lv()}

	vals, diags := r.create(ctx, planOf(credentialSpec, configured))
	if diags.HasError() {
		t.Fatal(diags)
	}
	if body := writes(g)[0].Body; body["base_url"] != nil {
		t.Fatalf("create sent base_url %v", body["base_url"])
	}
	// The gateway's view names every attribute, with null for what the credential has not.
	g.Put("credentials", vals["id"].S, map[string]any{"name": "azure", "kind": "api_key", "allowed_origins": []any{}, "allowed_provider": nil, "owner_org_id": nil, "base_url": nil})
	read, found, err := r.refresh(ctx, vals)
	if err != nil || !found {
		t.Fatalf("read: found %v err %v", found, err)
	}
	if changed := plannedChanges(t, credentialSpec, configured, read); len(changed) != 0 {
		t.Fatalf("the next plan changes %v", changed)
	}
}
