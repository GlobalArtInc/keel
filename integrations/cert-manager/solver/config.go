package solver

import (
	"bytes"
	"crypto/tls"
	"crypto/x509"
	"encoding/base64"
	"encoding/json"
	"errors"
	"fmt"
	"io"
	"net/url"
	"strings"

	extapi "k8s.io/apiextensions-apiserver/pkg/apis/apiextensions/v1"
)

const (
	defaultTTL = 60
	minTTL     = 60
	maxTTL     = 604800
)

type secretRef struct {
	Name string `json:"name"`
	Key  string `json:"key"`
}

type config struct {
	URL            string    `json:"url"`
	TokenSecretRef secretRef `json:"tokenSecretRef"`
	CABundle       string    `json:"caBundle"`
	ServerName     string    `json:"serverName"`
	TTL            *int      `json:"ttl"`
}

type settings struct {
	base   *url.URL
	secret secretRef
	tls    *tls.Config
	ttl    int
}

func loadConfig(raw *extapi.JSON) (*settings, error) {
	if raw == nil || len(raw.Raw) == 0 {
		return nil, errors.New("keel: solver config is missing")
	}
	var cfg config
	decoder := json.NewDecoder(bytes.NewReader(raw.Raw))
	decoder.DisallowUnknownFields()
	if err := decoder.Decode(&cfg); err != nil {
		return nil, fmt.Errorf("keel: decoding solver config: %w", err)
	}
	if _, err := decoder.Token(); !errors.Is(err, io.EOF) {
		return nil, errors.New("keel: solver config has trailing data")
	}
	base, err := parseBase(cfg.URL)
	if err != nil {
		return nil, err
	}
	if cfg.TokenSecretRef.Name == "" || cfg.TokenSecretRef.Key == "" {
		return nil, errors.New("keel: tokenSecretRef.name and tokenSecretRef.key are required")
	}
	tlsConfig, err := trust(cfg.CABundle, cfg.ServerName)
	if err != nil {
		return nil, err
	}
	ttl := defaultTTL
	if cfg.TTL != nil {
		ttl = *cfg.TTL
	}
	if ttl < minTTL || ttl > maxTTL {
		return nil, fmt.Errorf("keel: ttl must be between %d and %d, got %d", minTTL, maxTTL, ttl)
	}
	return &settings{base: base, secret: cfg.TokenSecretRef, tls: tlsConfig, ttl: ttl}, nil
}

func parseBase(raw string) (*url.URL, error) {
	if raw == "" {
		return nil, errors.New("keel: url is required")
	}
	base, err := url.Parse(raw)
	if err != nil {
		return nil, errors.New("keel: url is not a valid address")
	}
	if base.Scheme != "https" {
		return nil, errors.New("keel: url must use https")
	}
	if base.Host == "" || base.Hostname() == "" {
		return nil, errors.New("keel: url has no host")
	}
	if base.User != nil {
		return nil, errors.New("keel: url must not carry credentials")
	}
	if base.RawQuery != "" || base.ForceQuery || base.Fragment != "" {
		return nil, errors.New("keel: url must not carry a query or a fragment")
	}
	base.Path = strings.TrimRight(base.Path, "/")
	base.RawPath = ""
	return base, nil
}

func trust(bundle, serverName string) (*tls.Config, error) {
	tlsConfig := &tls.Config{MinVersion: tls.VersionTLS12}
	if serverName != "" {
		if strings.TrimSpace(serverName) != serverName {
			return nil, errors.New("keel: serverName must not have surrounding spaces")
		}
		tlsConfig.ServerName = serverName
	}
	if bundle == "" {
		return tlsConfig, nil
	}
	pemBytes, err := base64.StdEncoding.DecodeString(strings.TrimSpace(bundle))
	if err != nil {
		return nil, errors.New("keel: caBundle is not valid base64")
	}
	pool := x509.NewCertPool()
	if !pool.AppendCertsFromPEM(pemBytes) {
		return nil, errors.New("keel: caBundle holds no PEM certificate")
	}
	tlsConfig.RootCAs = pool
	return tlsConfig, nil
}
