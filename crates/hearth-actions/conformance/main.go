// Records the requests GitHub's scale set client sends, for
// tests/conformance.rs. A local stand-in answers from the script below, so this
// says what the client sends and how it reads these answers. It says nothing
// about what GitHub itself answers. Every token here is fake.
package main

import (
	"context"
	"crypto/rand"
	"crypto/rsa"
	"crypto/x509"
	"encoding/base64"
	"encoding/json"
	"encoding/pem"
	"fmt"
	"io"
	"log"
	"net/http"
	"net/http/httptest"
	"os"
	"strings"
	"sync"

	"github.com/actions/scaleset"
)

type exchange struct {
	Method        string `json:"method"`
	Path          string `json:"path"`
	Query         string `json:"query"`
	Accept        string `json:"accept"`
	ContentType   string `json:"content_type"`
	Authorization string `json:"authorization"`
	Capacity      string `json:"capacity"`
	Body          string `json:"body"`
	Status        int    `json:"status"`
	Response      string `json:"response"`
}

type reply struct {
	status int
	body   string
}

const sessionJSON = `{"sessionId":"11111111-2222-3333-4444-555555555555","ownerName":"hearth-test","messageQueueUrl":"{BASE}/queue/7?sessionId=s1","messageQueueAccessToken":"%s","statistics":{"totalAssignedJobs":2,"totalRunningJobs":1}}`

func batch(messageID int, assigned int, events ...string) string {
	body, _ := json.Marshal(map[string]any{
		"messageId":   messageID,
		"messageType": "RunnerScaleSetJobMessages",
		"body":        "[" + strings.Join(events, ",") + "]",
		"statistics":  map[string]int{"totalAssignedJobs": assigned},
	})
	return string(body)
}

const job = `"runnerRequestId":9101,"repositoryName":"app","ownerName":"acme","jobId":"j1","jobWorkflowRef":"acme/app/.github/workflows/ci.yml@refs/heads/main","jobDisplayName":"build","workflowRunId":77,"eventName":"push","requestLabels":["hearth"],"queueTime":"2026-11-04T01:02:03Z"`

var script = []reply{
	{201, `{"token":"fake-installation-token","expires_at":"2100-01-01T00:00:00Z"}`},
	{201, `{"token":"fake-registration-token","expires_at":"2100-01-01T00:00:00Z"}`},
	// A fresh registration token is not always usable at once.
	{401, ``},
	{200, `{"url":"{BASE}/tenant/","token":"{ADMIN_JWT}"}`},
	{200, `{"count":1,"value":[{"id":1,"name":"default","isDefaultGroup":true,"size":0}]}`},
	{200, `{"count":0,"value":[]}`},
	{200, `{"id":7,"name":"hearth","runnerGroupId":1,"statistics":{"totalAssignedJobs":0}}`},
	{200, fmt.Sprintf(sessionJSON, "fake-queue-token-1")},
	{202, ``},
	{200, batch(5, 1, `{"messageType":"JobAvailable",`+job+`}`)},
	{200, `{"count":1,"value":[9101]}`},
	{204, ``},
	{200, `{"runner":{"id":11,"name":"r1","runnerScaleSetId":7},"encodedJITConfig":"fake-jit-config"}`},
	{401, ``},
	{200, fmt.Sprintf(sessionJSON, "fake-queue-token-2")},
	{200, batch(6, 0,
		`{"messageType":"JobAssigned",`+job+`}`,
		`{"messageType":"JobStarted","runnerId":11,"runnerName":"r1",`+job+`}`,
		`{"messageType":"JobCompleted","result":"succeeded","runnerId":11,"runnerName":"r1",`+job+`}`)},
	{204, ``},
	{200, `{"count":1,"value":[{"id":11,"name":"r1","runnerScaleSetId":7}]}`},
	{204, ``},
	{204, ``},
	{204, ``},
}

func adminJWT() string {
	enc := base64.RawURLEncoding
	return enc.EncodeToString([]byte(`{"alg":"none","typ":"JWT"}`)) + "." +
		enc.EncodeToString([]byte(`{"exp":4102444800}`)) + ".c2ln"
}

func main() {
	var mu sync.Mutex
	var recorded []exchange
	var base string
	admin := adminJWT()

	server := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		mu.Lock()
		defer mu.Unlock()
		if len(recorded) >= len(script) {
			log.Fatalf("request past the script: %s %s", r.Method, r.URL)
		}
		next := script[len(recorded)]
		body, _ := io.ReadAll(r.Body)
		auth := r.Header.Get("Authorization")
		if strings.HasSuffix(r.URL.Path, "/access_tokens") {
			auth = "Bearer {APP_JWT}"
		}
		auth = strings.ReplaceAll(auth, admin, "{ADMIN_JWT}")
		recorded = append(recorded, exchange{
			Method:        r.Method,
			Path:          r.URL.Path,
			Query:         r.URL.RawQuery,
			Accept:        r.Header.Get("Accept"),
			ContentType:   r.Header.Get("Content-Type"),
			Authorization: auth,
			Capacity:      r.Header.Get("X-ScaleSetMaxCapacity"),
			Body:          strings.TrimSpace(strings.ReplaceAll(string(body), base, "{BASE}")),
			Status:        next.status,
			Response:      next.body,
		})
		served := strings.NewReplacer("{BASE}", base, "{ADMIN_JWT}", admin).Replace(next.body)
		w.WriteHeader(next.status)
		_, _ = w.Write([]byte(served))
	}))
	defer server.Close()
	base = server.URL

	key, err := rsa.GenerateKey(rand.Reader, 2048)
	check(err)
	keyPEM := pem.EncodeToMemory(&pem.Block{Type: "RSA PRIVATE KEY", Bytes: x509.MarshalPKCS1PrivateKey(key)})

	ctx := context.Background()
	client, err := scaleset.NewClientWithGitHubApp(scaleset.ClientWithGitHubAppConfig{
		GitHubConfigURL: base + "/acme/app",
		GitHubAppAuth:   scaleset.GitHubAppAuth{ClientID: "Iv1.test", InstallationID: 42, PrivateKey: string(keyPEM)},
		SystemInfo:      scaleset.SystemInfo{System: "hearth-conformance"},
	})
	check(err)

	group, err := client.GetRunnerGroupByName(ctx, "default")
	check(err)
	existing, err := client.GetRunnerScaleSet(ctx, group.ID, "hearth")
	check(err)
	if existing != nil {
		log.Fatal("the script has no scale set yet")
	}
	set, err := client.CreateRunnerScaleSet(ctx, &scaleset.RunnerScaleSet{
		Name:          "hearth",
		RunnerGroupID: group.ID,
		Labels:        []scaleset.Label{{Name: "hearth"}},
		RunnerSetting: scaleset.RunnerSetting{DisableUpdate: true},
	})
	check(err)
	session, err := client.MessageSessionClient(ctx, set.ID, "hearth-test")
	check(err)

	empty, err := session.GetMessage(ctx, 0, 2)
	check(err)
	if empty != nil {
		log.Fatal("the first poll should be empty")
	}
	first, err := session.GetMessage(ctx, 0, 2)
	check(err)
	_, err = session.AcquireJobs(ctx, []int64{first.JobAvailableMessages[0].RunnerRequestID})
	check(err)
	check(session.DeleteMessage(ctx, first.MessageID))
	jit, err := client.GenerateJitRunnerConfig(ctx, &scaleset.RunnerScaleSetJitRunnerSetting{Name: "r1", WorkFolder: "_work"}, set.ID)
	check(err)
	second, err := session.GetMessage(ctx, first.MessageID, 2)
	check(err)
	check(session.DeleteMessage(ctx, second.MessageID))
	runner, err := client.GetRunnerByName(ctx, jit.Runner.Name)
	check(err)
	check(client.RemoveRunner(ctx, int64(runner.ID)))
	check(session.Close(ctx))
	check(client.DeleteRunnerScaleSet(ctx, set.ID))

	mu.Lock()
	defer mu.Unlock()
	if len(recorded) != len(script) {
		log.Fatalf("%d requests for %d script entries", len(recorded), len(script))
	}
	encoder := json.NewEncoder(os.Stdout)
	encoder.SetEscapeHTML(false)
	for _, e := range recorded {
		check(encoder.Encode(e))
	}
}

func check(err error) {
	if err != nil {
		log.Fatal(err)
	}
}
