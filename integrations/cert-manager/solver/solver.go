package solver

import (
	"context"
	"errors"
	"fmt"
	"regexp"
	"strings"
	"time"

	"github.com/cert-manager/cert-manager/pkg/acme/webhook/apis/acme/v1alpha1"
	metav1 "k8s.io/apimachinery/pkg/apis/meta/v1"
	"k8s.io/client-go/kubernetes"
	"k8s.io/client-go/rest"
	"k8s.io/klog/v2"
)

const (
	ProviderName = "keel"

	pageSize   = 100
	maxPages   = 500
	typeTXT    = "TXT"
	apex       = "@"
	secretWait = 15 * time.Second

	deleteAttempts = 3

	zoneList     = "dns.zone.list"
	recordList   = "dns.record.list"
	recordCreate = "dns.record.create"
	recordDelete = "dns.record.delete"
)

var (
	idPattern  = regexp.MustCompile(`^[0-7][0-9A-HJKMNP-TV-Z]{25}$`)
	keyPattern = regexp.MustCompile(`^[A-Za-z0-9+/=_-]{1,255}$`)
)

type Solver struct {
	kube kubernetes.Interface
}

type zone struct {
	ID   string `json:"id"`
	Name string `json:"name"`
}

type record struct {
	ID     string `json:"id"`
	ZoneID string `json:"zoneId"`
	Type   string `json:"type"`
	Name   string `json:"name"`
	Value  string `json:"value"`
}

type page[T any] struct {
	Data  []T    `json:"data"`
	Total uint64 `json:"total"`
}

type listFilter struct {
	Key   string   `json:"key"`
	Value []string `json:"value"`
}

type listQuery struct {
	Page     int               `json:"page"`
	PageSize int               `json:"pageSize"`
	Search   string            `json:"search,omitempty"`
	Filters  []listFilter      `json:"filters,omitempty"`
	Scope    map[string]string `json:"scope,omitempty"`
}

type recordParams struct {
	Zone  string `json:"zone"`
	Type  string `json:"type"`
	Name  string `json:"name"`
	Value string `json:"value"`
	TTL   int    `json:"ttl"`
}

type deleteParams struct {
	IDs []string `json:"ids"`
}

type deleted struct {
	Deleted uint64 `json:"deleted"`
}

type challenge struct {
	fqdn  string
	value string
	ttl   int
}

func (s *Solver) Name() string {
	return ProviderName
}

func (s *Solver) Initialize(kubeClientConfig *rest.Config, _ <-chan struct{}) error {
	kube, err := kubernetes.NewForConfig(kubeClientConfig)
	if err != nil {
		return fmt.Errorf("keel: building kubernetes client: %w", err)
	}
	s.kube = kube
	return nil
}

func (s *Solver) Present(request *v1alpha1.ChallengeRequest) error {
	ctx := context.Background()
	api, want, err := s.prepare(ctx, request)
	if err != nil {
		return err
	}
	defer api.close()
	found, err := api.findZone(ctx, want.fqdn)
	if err != nil {
		return err
	}
	if found == nil {
		return fmt.Errorf("keel: no zone of this token holds %s", want.fqdn)
	}
	name := relative(want.fqdn, found.Name)
	existing, err := api.matching(ctx, found.ID, name, want.value)
	if err != nil {
		return err
	}
	if len(existing) > 0 {
		return nil
	}
	var created record
	err = api.call(ctx, recordCreate, recordParams{
		Zone:  found.ID,
		Type:  typeTXT,
		Name:  name,
		Value: want.value,
		TTL:   want.ttl,
	}, &created)
	if err != nil {
		return err
	}
	if created.ZoneID != found.ID || created.Type != typeTXT || created.Name != name || created.Value != want.value {
		return fmt.Errorf("keel %s: the created record of %s does not match the request", recordCreate, want.fqdn)
	}
	klog.Infof("keel: presented TXT %s in zone %s", want.fqdn, found.Name)
	return nil
}

func (s *Solver) CleanUp(request *v1alpha1.ChallengeRequest) error {
	ctx := context.Background()
	api, want, err := s.prepare(ctx, request)
	if err != nil {
		return err
	}
	defer api.close()
	found, err := api.findZone(ctx, want.fqdn)
	if err != nil {
		return err
	}
	if found == nil {
		return nil
	}
	name := relative(want.fqdn, found.Name)
	var refused error
	for attempt := 0; attempt < deleteAttempts; attempt++ {
		ids, err := api.matching(ctx, found.ID, name, want.value)
		if err != nil {
			return err
		}
		if len(ids) == 0 {
			return nil
		}
		var result deleted
		err = api.call(ctx, recordDelete, deleteParams{IDs: ids}, &result)
		if err == nil {
			klog.Infof("keel: cleaned up TXT %s in zone %s", want.fqdn, found.Name)
			return nil
		}
		if !isNotFound(err) {
			return err
		}
		refused = err
	}
	return fmt.Errorf("keel: records of %s kept vanishing during %d delete attempts: %w", want.fqdn, deleteAttempts, refused)
}

func (s *Solver) prepare(ctx context.Context, request *v1alpha1.ChallengeRequest) (*client, challenge, error) {
	if request == nil {
		return nil, challenge{}, errors.New("keel: challenge request is missing")
	}
	cfg, err := loadConfig(request.Config)
	if err != nil {
		return nil, challenge{}, err
	}
	fqdn, err := normalizeFQDN(request.ResolvedFQDN)
	if err != nil {
		return nil, challenge{}, err
	}
	if !keyPattern.MatchString(request.Key) {
		return nil, challenge{}, fmt.Errorf("keel: challenge key for %s is not a TXT token", fqdn)
	}
	token, err := s.token(ctx, request.ResourceNamespace, cfg.secret)
	if err != nil {
		return nil, challenge{}, err
	}
	return newClient(cfg.base, token, cfg.tls), challenge{
		fqdn:  fqdn,
		value: `"` + request.Key + `"`,
		ttl:   cfg.ttl,
	}, nil
}

func (s *Solver) token(ctx context.Context, namespace string, ref secretRef) (string, error) {
	if s.kube == nil {
		return "", errors.New("keel: kubernetes client is not initialized")
	}
	if namespace == "" {
		return "", errors.New("keel: challenge request has no resource namespace")
	}
	ctx, cancel := context.WithTimeout(ctx, secretWait)
	defer cancel()
	secret, err := s.kube.CoreV1().Secrets(namespace).Get(ctx, ref.Name, metav1.GetOptions{})
	if err != nil {
		return "", fmt.Errorf("keel: reading secret %s/%s: %w", namespace, ref.Name, err)
	}
	raw, ok := secret.Data[ref.Key]
	if !ok {
		return "", fmt.Errorf("keel: secret %s/%s has no key %q", namespace, ref.Name, ref.Key)
	}
	token := strings.TrimSpace(string(raw))
	if token == "" {
		return "", fmt.Errorf("keel: key %q of secret %s/%s is empty", ref.Key, namespace, ref.Name)
	}
	if !validToken(token) {
		return "", fmt.Errorf("keel: key %q of secret %s/%s is not a Keel API token", ref.Key, namespace, ref.Name)
	}
	return token, nil
}

func normalizeFQDN(raw string) (string, error) {
	fqdn := strings.ToLower(strings.TrimSuffix(raw, "."))
	if fqdn == "" || len(fqdn) > 253 {
		return "", fmt.Errorf("keel: resolved FQDN %q is not a domain name", raw)
	}
	for _, label := range strings.Split(fqdn, ".") {
		if label == "" || len(label) > 63 {
			return "", fmt.Errorf("keel: resolved FQDN %q is not a domain name", raw)
		}
		for i := 0; i < len(label); i++ {
			b := label[i]
			if !(b >= 'a' && b <= 'z' || b >= '0' && b <= '9' || b == '-' || b == '_') {
				return "", fmt.Errorf("keel: resolved FQDN %q is not a domain name", raw)
			}
		}
	}
	return fqdn, nil
}

func suffixes(fqdn string) []string {
	labels := strings.Split(fqdn, ".")
	names := make([]string, 0, len(labels))
	for i := range labels {
		names = append(names, strings.Join(labels[i:], "."))
	}
	return names
}

func relative(fqdn, zoneName string) string {
	if fqdn == zoneName {
		return apex
	}
	return strings.TrimSuffix(fqdn, "."+zoneName)
}

func (c *client) findZone(ctx context.Context, fqdn string) (*zone, error) {
	candidates := suffixes(fqdn)
	wanted := make(map[string]bool, len(candidates))
	for _, name := range candidates {
		wanted[name] = true
	}
	var best *zone
	ambiguous := false
	err := listAll(ctx, c, zoneList, func(number int) listQuery {
		return listQuery{
			Page:     number,
			PageSize: pageSize,
			Filters:  []listFilter{{Key: "name", Value: candidates}},
		}
	}, func(row zone) error {
		if !wanted[row.Name] {
			return nil
		}
		if !idPattern.MatchString(row.ID) {
			return fmt.Errorf("keel %s: zone %s has a malformed id", zoneList, row.Name)
		}
		switch {
		case best == nil || len(row.Name) > len(best.Name):
			picked := row
			best = &picked
			ambiguous = false
		case row.Name == best.Name && row.ID != best.ID:
			ambiguous = true
		}
		return nil
	})
	if err != nil {
		return nil, err
	}
	if ambiguous {
		return nil, fmt.Errorf("keel: more than one zone named %s holds %s", best.Name, fqdn)
	}
	return best, nil
}

func (c *client) matching(ctx context.Context, zoneID, name, value string) ([]string, error) {
	var ids []string
	seen := map[string]bool{}
	err := listAll(ctx, c, recordList, func(number int) listQuery {
		return listQuery{
			Page:     number,
			PageSize: pageSize,
			Search:   strings.Trim(value, `"`),
			Scope:    map[string]string{"zone_id": zoneID},
		}
	}, func(row record) error {
		if row.ZoneID != zoneID || row.Type != typeTXT || row.Name != name || row.Value != value {
			return nil
		}
		if !idPattern.MatchString(row.ID) {
			return fmt.Errorf("keel %s: record of %s has a malformed id", recordList, name)
		}
		if !seen[row.ID] {
			seen[row.ID] = true
			ids = append(ids, row.ID)
		}
		return nil
	})
	return ids, err
}

func listAll[T any](ctx context.Context, c *client, function string, query func(int) listQuery, visit func(T) error) error {
	var seen uint64
	for number := 1; number <= maxPages; number++ {
		var current page[T]
		if err := c.call(ctx, function, query(number), &current); err != nil {
			return err
		}
		for _, row := range current.Data {
			if err := visit(row); err != nil {
				return err
			}
		}
		seen += uint64(len(current.Data))
		if len(current.Data) == 0 || seen >= current.Total {
			return nil
		}
	}
	return fmt.Errorf("keel %s: more than %d pages", function, maxPages)
}
