//go:build !(vaniapp && cgo && (darwin || linux))

package main

import "errors"

// cmdApp in a build that does not hold the desktop app (app_host.go).
func (e *env) cmdApp(args []string) error {
	if err := parse(e.newFlags("app"), args); err != nil {
		return err
	}
	return errors.New("app: this build of vani has no app; app/scripts/build.sh builds one that does")
}
