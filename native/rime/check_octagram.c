/* Standalone Linux / Android integration test. Run in an isolated data directory.
 * Inspect only this process's memory map, never a user's input or dictionary. */
#include <rime_api.h>
#include <stdio.h>
#include <string.h>

static int check_mapping(const char *expected) {
    FILE *maps = fopen("/proc/self/maps", "r");
    if (!maps) return 0;
    int mapped = 0, found = 0;
    char line[4096];
    while (fgets(line, sizeof line, maps)) {
        line[strcspn(line, "\n")] = 0;
        size_t len = strlen(line);
        if (len < 5 || strcmp(line + len - 5, ".gram")) continue;
        mapped++;
        const char *name = strrchr(line, '/');
        if (name && !strcmp(name + 1, expected)) found++;
    }
    fclose(maps);
    return !strcmp(expected, "-") ? mapped == 0 : mapped == 1 && found == 1;
}

int main(int argc, char **argv) {
    if (argc != 4) {
        fputs("usage: check_octagram SHARED_DIR USER_DIR MODEL.gram|-\n", stderr);
        return 2;
    }
    RimeApi *api = rime_get_api();
    RIME_STRUCT(RimeTraits, traits);
    traits.shared_data_dir = argv[1];
    traits.user_data_dir = argv[2];
    traits.app_name = "rime.pawssh_test";
    traits.log_dir = "";
    traits.min_log_level = 3;
    api->setup(&traits);
    api->initialize(&traits);
    RimeSessionId id = api->create_session();
    int ok = api->find_module("octagram") && api->find_module("grammar") &&
             id && api->select_schema(id, "wanxiang");
    if (ok) {
        api->set_option(id, "ascii_mode", False);
        for (const char *key = "nihaoshijie"; *key && ok; ++key)
            ok = api->process_key(id, *key, 0);
        RIME_STRUCT(RimeContext, ctx);
        if (api->get_context(id, &ctx)) {
            ok = ok && ctx.menu.num_candidates > 0 && check_mapping(argv[3]);
            api->free_context(&ctx);
        } else ok = 0;
    }
    if (id) api->destroy_session(id);
    api->finalize();
    puts(ok ? "PASS Octagram modules, candidates and model mapping"
            : "FAIL Octagram modules, candidates or model mapping");
    return ok ? 0 : 1;
}
