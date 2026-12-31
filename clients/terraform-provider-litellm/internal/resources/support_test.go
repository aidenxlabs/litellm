package resources

import (
	"context"
	"encoding/json"
	"net/http"
	"strings"
	"testing"
	"time"

	"github.com/hashicorp/terraform-plugin-framework/datasource"
	"github.com/hashicorp/terraform-plugin-framework/provider"
	"github.com/hashicorp/terraform-plugin-framework/providerserver"
	"github.com/hashicorp/terraform-plugin-framework/resource"
	"github.com/hashicorp/terraform-plugin-go/tfprotov6"
	"github.com/hashicorp/terraform-plugin-go/tftypes"

	"github.com/litellm/terraform-provider-litellm/internal/client"
	"github.com/litellm/terraform-provider-litellm/internal/fakegateway"
)

func testClient(t *testing.T, g *fakegateway.Gateway) *client.Client {
	t.Helper()
	c, err := client.New(g.URL(), "test-key", "")
	if err != nil {
		t.Fatal(err)
	}
	c.SetRetryBackoff(time.Millisecond)
	return c
}

func newEngine(t *testing.T, spec *Spec, g *fakegateway.Gateway) *generic {
	t.Helper()
	g.NoIfMatch[strings.TrimPrefix(spec.Path, "/")] = spec.NoIfMatch
	return &generic{spec: spec, c: testClient(t, g)}
}

func sv(s string) Val        { return Val{S: s} }
func bv(b bool) Val          { return Val{B: b} }
func iv(i int64) Val         { return Val{I: i} }
func lv(items ...string) Val { return Val{L: items} }
func jv(text string) Val     { return Val{S: text} }

// planOf is what Terraform hands Create: the configured values, unknown for every attribute the
// gateway fills, null for the rest.
func planOf(spec *Spec, set Values) Values {
	out := Values{}
	for _, a := range spec.AllAttrs() {
		if v, ok := set[a.Name]; ok {
			out[a.Name] = v
			continue
		}
		if _, _, computed := flags(a); computed {
			out[a.Name] = Val{Unknown: true}
		} else {
			out[a.Name] = Val{Null: true}
		}
	}
	return out
}

// onlyResource is a provider with the one resource of a spec.
type onlyResource struct{ spec *Spec }

func (onlyResource) Metadata(_ context.Context, _ provider.MetadataRequest, resp *provider.MetadataResponse) {
	resp.TypeName = "litellm"
}

func (onlyResource) Schema(context.Context, provider.SchemaRequest, *provider.SchemaResponse) {}

func (onlyResource) Configure(context.Context, provider.ConfigureRequest, *provider.ConfigureResponse) {
}

func (onlyResource) DataSources(context.Context) []func() datasource.DataSource { return nil }

func (p onlyResource) Resources(context.Context) []func() resource.Resource {
	return []func() resource.Resource{New(p.spec)}
}

// plannedChanges names the attributes that the next plan of the configuration `configured` changes in
// `state`. The framework makes the plan; the test only proposes what Terraform does: the configured
// value, and for an attribute left out the one in the state where the gateway may fill it.
func plannedChanges(t *testing.T, spec *Spec, configured, state Values) []string {
	t.Helper()
	ctx := context.Background()
	config, prior, proposed := map[string]tftypes.Value{}, map[string]tftypes.Value{}, map[string]tftypes.Value{}
	for _, a := range spec.AllAttrs() {
		value := func(v Val) tftypes.Value {
			av, diags := AttrValue(ctx, a, v)
			if diags.HasError() {
				t.Fatalf("%s: %v", a.Name, diags)
			}
			out, err := av.ToTerraformValue(ctx)
			if err != nil {
				t.Fatalf("%s: %v", a.Name, err)
			}
			return out
		}
		set, ok := configured[a.Name]
		if !ok {
			set = Val{Null: true}
		}
		config[a.Name], prior[a.Name] = value(set), value(state[a.Name])
		proposed[a.Name] = config[a.Name]
		if _, _, computed := flags(a); computed && !ok {
			proposed[a.Name] = prior[a.Name]
		}
	}
	object := Schema(spec).Type().TerraformType(ctx)
	wire := func(values map[string]tftypes.Value) *tfprotov6.DynamicValue {
		out, err := tfprotov6.NewDynamicValue(object, tftypes.NewValue(object, values))
		if err != nil {
			t.Fatal(err)
		}
		return &out
	}
	resp, err := providerserver.NewProtocol6(onlyResource{spec})().PlanResourceChange(ctx, &tfprotov6.PlanResourceChangeRequest{
		TypeName:         "litellm_" + spec.TypeName,
		Config:           wire(config),
		PriorState:       wire(prior),
		ProposedNewState: wire(proposed),
	})
	if err != nil {
		t.Fatal(err)
	}
	for _, d := range resp.Diagnostics {
		t.Fatalf("plan: %s: %s", d.Summary, d.Detail)
	}
	planned, err := resp.PlannedState.Unmarshal(object)
	if err != nil {
		t.Fatal(err)
	}
	after := map[string]tftypes.Value{}
	if err := planned.As(&after); err != nil {
		t.Fatal(err)
	}
	var changed []string
	for _, a := range spec.AllAttrs() {
		if !after[a.Name].Equal(prior[a.Name]) {
			changed = append(changed, a.Name)
		}
	}
	return changed
}

func writes(g *fakegateway.Gateway) []fakegateway.Request {
	var out []fakegateway.Request
	for _, r := range g.Requests() {
		if r.Method != http.MethodGet {
			out = append(out, r)
		}
	}
	return out
}

func jsonNumber(s string) json.Number { return json.Number(s) }
