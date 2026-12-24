package main

import (
	"fmt"
	"os"

	"github.com/cert-manager/cert-manager/pkg/acme/webhook/cmd"

	"github.com/GlobalArtInc/keel/integrations/cert-manager/solver"
)

func main() {
	group := os.Getenv("GROUP_NAME")
	if group == "" {
		fmt.Fprintln(os.Stderr, "GROUP_NAME is not set: it must name the API group the webhook serves, such as acme.keel.globalart.dev")
		os.Exit(1)
	}
	cmd.RunWebhookServer(group, &solver.Solver{})
}
