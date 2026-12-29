// Spike for #237, test B: an authorization-plugin mechanism that stands in for
// loginwindow:login and hands loginwindow the credentials macrdp received over RDP
// (here: a root-only file the installer wrote), so login needs no synthetic input.
#include <Security/AuthorizationPlugin.h>
#include <Security/AuthorizationTags.h>
#include <os/log.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <unistd.h>

#define CREDS "/var/db/macrdp-autologin/creds"

static const AuthorizationCallbacks *cb;
static os_log_t lg;
typedef struct { AuthorizationEngineRef engine; } Mech;

static void set_ctx(AuthorizationEngineRef e, const char *key, const char *v) {
    // NUL included: loginwindow reads these as C strings.
    AuthorizationValue val = { strlen(v) + 1, (void *)v };
    OSStatus s = cb->SetContextValue(e, key, kAuthorizationContextFlagExtractable, &val);
    os_log(lg, "SetContextValue %{public}s -> %d", key, (int)s);
}

static OSStatus invoke(AuthorizationMechanismRef m) {
    AuthorizationEngineRef e = ((Mech *)m)->engine;
    char buf[1024] = {0};
    FILE *f = fopen(CREDS, "r");
    size_t n = f ? fread(buf, 1, sizeof buf - 1, f) : 0;
    if (f) fclose(f);
    char *nl = memchr(buf, '\n', n);
    os_log(lg, "invoke uid=%d creds=%{public}s", getuid(), nl ? "ok" : "missing");
    if (!nl) return cb->SetResult(e, kAuthorizationResultDeny);
    *nl = 0;
    unlink(CREDS);  // single use
    set_ctx(e, kAuthorizationEnvironmentUsername, buf);
    set_ctx(e, kAuthorizationEnvironmentPassword, nl + 1);
    memset(buf, 0, sizeof buf);
    return cb->SetResult(e, kAuthorizationResultAllow);
}

static OSStatus mcreate(AuthorizationPluginRef p, AuthorizationEngineRef e, AuthorizationMechanismId id, AuthorizationMechanismRef *out) {
    Mech *m = calloc(1, sizeof *m); m->engine = e; *out = m; return errAuthorizationSuccess;
}
static OSStatus mdeact(AuthorizationMechanismRef m) { return cb->DidDeactivate(((Mech *)m)->engine); }
static OSStatus mdestroy(AuthorizationMechanismRef m) { free(m); return errAuthorizationSuccess; }
static OSStatus pdestroy(AuthorizationPluginRef p) { return errAuthorizationSuccess; }

static AuthorizationPluginInterface iface = {
    kAuthorizationPluginInterfaceVersion, pdestroy, mcreate, invoke, mdeact, mdestroy,
};

OSStatus AuthorizationPluginCreate(const AuthorizationCallbacks *callbacks, AuthorizationPluginRef *plugin,
                                   const AuthorizationPluginInterface **out) {
    cb = callbacks; lg = os_log_create("com.clintcan.macrdp.autologin", "plugin");
    os_log(lg, "plugin loaded");
    *plugin = (AuthorizationPluginRef)&iface; *out = &iface;
    return errAuthorizationSuccess;
}
