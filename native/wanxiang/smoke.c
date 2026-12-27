/* Test the unpacked production dictionary through the same C API as Android. */
#include <rime_api.h>
#include <stdio.h>
#include <string.h>

static int check(RimeApi *api, RimeSessionId id, const char *keys, const char *expected) {
    RIME_STRUCT(RimeCommit, commit);
    RIME_STRUCT(RimeContext, context);
    api->clear_composition(id);
    for (const char *key = keys; *key; ++key) {
        if (!api->process_key(id, *key, 0)) return 0;
        if (api->get_commit(id, &commit)) {
            api->free_commit(&commit);
            return 0;  /* Pinyin must stay in the client while composing. */
        }
    }
    if (!api->get_context(id, &context)) return 0;
    int ok = context.menu.page_size == 8 && context.menu.num_candidates > 0 &&
             strcmp(context.menu.candidates[0].text, expected) == 0;
    api->free_context(&context);
    if (!ok || !api->select_candidate_on_current_page(id, 0) || !api->get_commit(id, &commit))
        return 0;
    ok = !strcmp(expected, commit.text);
    api->free_commit(&commit);
    if (api->get_commit(id, &commit)) {
        api->free_commit(&commit);
        return 0;
    }
    return ok;
}

int main(int argc, char **argv) {
    if (argc != 3) return 2;
    RimeApi *api = rime_get_api();
    RIME_STRUCT(RimeTraits, traits);
    traits.shared_data_dir = argv[1];
    traits.user_data_dir = argv[2];
    traits.app_name = "rime.relay_smoke";
    traits.log_dir = "";
    traits.min_log_level = 2;
    api->setup(&traits);
    api->initialize(&traits);
    RimeSessionId id = api->create_session();
    if (!id || !api->select_schema(id, "wanxiang")) return 2;
    api->set_option(id, "ascii_mode", False);
    const char *cases[][2] = {
        {"nihao", "你好"}, {"nh", "你好"}, {"xi'an", "西安"},
        {"nihoa", "你好"}, {"nihso", "你好"}, {"nihap", "你好"},
        {"wanxiamgpinyin", "万象拼音"},
        {"zhongwen", "中文"}, {"nihaoshijie", "你好世界"}, {"wanxiangpinyin", "万象拼音"},
        {"zongguo", "中国"}, {"cufa", "出发"}, {"sijie", "世界"},
        {"wanang", "晚安"}, {"shenyin", "声音"}, {"pingyin", "拼音"},
        {"wanxianpinyin", "万象拼音"}, {"zhuanhuang", "转换"}, {"zonwen", "中文"},
        {"lihao", "利好"}, {"renmin", "人民"}, {"lenmin", "冷名"},
    };
    int failures = 0;
    for (size_t i = 0; i < sizeof(cases) / sizeof(*cases); i++) {
        int ok = check(api, id, cases[i][0], cases[i][1]);
        printf("%s %s → %s\n", ok ? "PASS" : "FAIL", cases[i][0], cases[i][1]);
        failures += !ok;
    }
    api->destroy_session(id);
    api->finalize();
    return failures ? 1 : 0;
}
