package solver

import (
	"bytes"
	"context"
	"crypto/tls"
	"encoding/json"
	"errors"
	"fmt"
	"io"
	"net"
	"net/http"
	"net/url"
	"time"
)

const (
	requestTimeout = 15 * time.Second
	answerLimit    = 1 << 20
	tokenPrefix    = "kat_"
)

type client struct {
	base      *url.URL
	token     string
	http      *http.Client
	transport *http.Transport
}

type callError struct {
	Function  string
	Status    int
	Code      string
	Key       string
	RequestID string
}

func (e *callError) Error() string {
	return fmt.Sprintf("keel %s: refused with status %d, code %q, key %q, request %q", e.Function, e.Status, e.Code, e.Key, e.RequestID)
}

type envelope struct {
	OK    *bool           `json:"ok"`
	Data  json.RawMessage `json:"data"`
	Error *struct {
		Code      string `json:"code"`
		Key       string `json:"key"`
		RequestID string `json:"requestId"`
	} `json:"error"`
}

func validToken(token string) bool {
	if len(token) <= len(tokenPrefix) || token[:len(tokenPrefix)] != tokenPrefix {
		return false
	}
	for i := 0; i < len(token); i++ {
		b := token[i]
		if b < 0x21 || b > 0x7e || b == '"' || b == ',' || b == ';' || b == '\\' {
			return false
		}
	}
	return true
}

func newClient(base *url.URL, token string, tlsConfig *tls.Config) *client {
	transport := &http.Transport{
		Proxy: nil,
		DialContext: (&net.Dialer{
			Timeout:   requestTimeout,
			KeepAlive: 30 * time.Second,
		}).DialContext,
		TLSClientConfig:       tlsConfig.Clone(),
		TLSHandshakeTimeout:   requestTimeout,
		ResponseHeaderTimeout: requestTimeout,
		MaxIdleConns:          2,
		IdleConnTimeout:       30 * time.Second,
	}
	return &client{
		base:      base,
		token:     token,
		transport: transport,
		http: &http.Client{
			Transport: transport,
			Timeout:   requestTimeout,
			CheckRedirect: func(*http.Request, []*http.Request) error {
				return http.ErrUseLastResponse
			},
		},
	}
}

func (c *client) close() {
	c.transport.CloseIdleConnections()
}

func (c *client) call(ctx context.Context, function string, params any, out any) error {
	body, err := json.Marshal(params)
	if err != nil {
		return fmt.Errorf("keel %s: encoding parameters: %w", function, err)
	}
	endpoint := c.base.JoinPath("api", "v1", "call", function)
	ctx, cancel := context.WithTimeout(ctx, requestTimeout)
	defer cancel()
	request, err := http.NewRequestWithContext(ctx, http.MethodPost, endpoint.String(), bytes.NewReader(body))
	if err != nil {
		return fmt.Errorf("keel %s: building request: %w", function, err)
	}
	request.Header.Set("Authorization", "Bearer "+c.token)
	request.Header.Set("Content-Type", "application/json")
	request.Header.Set("Accept", "application/json")
	response, err := c.http.Do(request)
	if err != nil {
		return fmt.Errorf("keel %s: request failed: %w", function, err)
	}
	defer response.Body.Close()
	if response.StatusCode >= 300 && response.StatusCode < 400 {
		return fmt.Errorf("keel %s: redirect with status %d is not followed", function, response.StatusCode)
	}
	answer, err := io.ReadAll(io.LimitReader(response.Body, answerLimit+1))
	if err != nil {
		return fmt.Errorf("keel %s: reading answer with status %d: %w", function, response.StatusCode, err)
	}
	if len(answer) > answerLimit {
		return fmt.Errorf("keel %s: answer with status %d exceeds %d bytes", function, response.StatusCode, answerLimit)
	}
	var env envelope
	if err := json.Unmarshal(answer, &env); err != nil || env.OK == nil {
		return fmt.Errorf("keel %s: answer with status %d is not an envelope", function, response.StatusCode)
	}
	if !*env.OK {
		if env.Error == nil {
			return fmt.Errorf("keel %s: error envelope with status %d has no error", function, response.StatusCode)
		}
		return &callError{
			Function:  function,
			Status:    response.StatusCode,
			Code:      env.Error.Code,
			Key:       env.Error.Key,
			RequestID: env.Error.RequestID,
		}
	}
	if response.StatusCode != http.StatusOK {
		return fmt.Errorf("keel %s: ok envelope with status %d", function, response.StatusCode)
	}
	if len(env.Data) == 0 {
		return fmt.Errorf("keel %s: ok envelope has no data", function)
	}
	if err := json.Unmarshal(env.Data, out); err != nil {
		return fmt.Errorf("keel %s: data does not fit the expected shape", function)
	}
	return nil
}

func isNotFound(err error) bool {
	var refused *callError
	return errors.As(err, &refused) && refused.Code == "not_found"
}
