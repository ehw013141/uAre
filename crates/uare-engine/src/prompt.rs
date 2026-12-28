use std::fs;
use std::path::Path;

use crate::EngineError;

pub const ONBOARDING_THRESHOLD: i64 = 3;

/// 冷区「诚实与边界铁律」：紧跟身份/模型行，吃满前缀缓存。
const HONESTY_SECTION: &str = "# 诚实与边界

- 只用当前已挂载的工具；没实读过的文件、没跑过的命令、没查证过的旧事，不许编造细节。
- 记忆里没有的旧事、旧坑或备选点子，先调用 recall 查阅，查不到就直说没查到。
- 需要批量读取、筛选、统计多个文件或交叉比对多条记录/网页时，优先用一次 run_script 在本地算好精炼结果再返回，不要逐个反复调用单文件工具。
- 用户明确要求记住、修改、删除记忆或记笔记时，必须实际调用 remember 并照工具回执答复，不能不调用就口头答应「已记住」「已删除」。";

pub fn completes_onboarding(agent_id: &str, completed: bool, prior_user_count: i64) -> bool {
    agent_id == "default" && !completed && prior_user_count + 1 >= ONBOARDING_THRESHOLD
}

fn safe_agent_id(agent_id: &str) -> bool {
    uare_storage::is_safe_id(agent_id)
}

fn read_optional(path: &Path) -> String {
    fs::read_to_string(path)
        .unwrap_or_default()
        .trim()
        .to_string()
}

fn permission_section(
    data_dir: &Path,
    agent_id: &str,
    policy: &uare_storage::policy::AgentPolicy,
) -> String {
    let workspace = uare_storage::workspace::workspace_dir(data_dir, agent_id);
    let resolved = fs::canonicalize(&workspace).unwrap_or(workspace);
    let workspace_text = uare_storage::workspace::display_path(&resolved);
    let mode_text = match policy.scope {
        uare_storage::policy::PermissionScope::Workspace => {
            "仅限专属空间（只能查看和修改这个文件夹里的内容）"
        }
        uare_storage::policy::PermissionScope::Global => {
            "全局可见（可以查看电脑上的文件，修改或删除前会请用户确认）"
        }
    };
    let shell_hint = match policy.scope {
        uare_storage::policy::PermissionScope::Workspace => {
            "在专属空间模式下不能执行命令（run_shell）。"
        }
        uare_storage::policy::PermissionScope::Global => {
            "执行命令和修改文件前会请用户确认，除非用户已选择「总是允许」。"
        }
    };
    format!("# 文件权限\n\n当前权限模式：{mode_text}\n专属工作区：{workspace_text}\n{shell_hint}")
}

fn skills_section(data_dir: &Path, policy: &uare_storage::policy::AgentPolicy) -> Option<String> {
    if policy.enabled_skills.is_empty() {
        return None;
    }
    let lines: Vec<String> = uare_storage::skills::list_skills(data_dir)
        .into_iter()
        .filter(|skill| policy.allows_skill(&skill.name))
        .filter_map(|skill| {
            let name = skill.name.trim();
            if name.is_empty() {
                return None;
            }
            let description = skill.description.replace('\n', " ");
            Some(format!("- {name}: {}", description.trim()))
        })
        .collect();
    if lines.is_empty() {
        return None;
    }
    Some(format!(
        "# 已启用的技能\n\n下面只是技能目录。需要用到哪项技能时，先用 read_skill 读取它的完整说明，再照着做，不要凭空猜测。\n\n{}",
        lines.join("\n")
    ))
}

pub fn build_system_prompt(
    data_dir: &Path,
    agent_id: &str,
    onboarding_completed: bool,
    user_message_count: i64,
    model: &str,
    policy: &uare_storage::policy::AgentPolicy,
) -> Result<String, EngineError> {
    if !safe_agent_id(agent_id) {
        return Err(EngineError::Prompt("伙伴标识不合法。".to_string()));
    }
    let root = data_dir.join("agents").join(agent_id);
    let soul = fs::read_to_string(root.join("SOUL.md"))
        .map_err(|_| EngineError::Prompt("没有找到这位伙伴的人格设定文件。".to_string()))?
        .trim()
        .to_string();
    if soul.is_empty() {
        return Err(EngineError::Prompt(
            "这位伙伴的人格设定是空的。".to_string(),
        ));
    }

    let mut sections = vec![soul];
    // 身份段固定在人格设定之后、其余内容之前（冷区），改名时始终以最新名字自称。
    let agent_name = uare_storage::agents::read_agent(data_dir, agent_id)
        .map(|meta| meta.name.trim().to_string())
        .unwrap_or_default();
    if !agent_name.is_empty() {
        sections.push(format!("你当前的名字是：{agent_name}。"));
    }
    let model_name = if model.trim().is_empty() {
        "未知模型"
    } else {
        model.trim()
    };
    sections.push(format!("当前运行在 uAre 桌面端，底层模型为：{model_name}"));
    sections.push(HONESTY_SECTION.to_string());
    sections.push(permission_section(data_dir, agent_id, policy));
    if let Some(skills) = skills_section(data_dir, policy) {
        sections.push(skills);
    }
    let today = chrono::Local::now().format("%Y-%m-%d").to_string();
    sections.push(format!("# 当前日期\n\n今天是 {today}。"));
    if agent_id == "default" && !onboarding_completed && user_message_count < ONBOARDING_THRESHOLD {
        let onboarding = read_optional(&root.join("onboarding.md"));
        if !onboarding.is_empty() {
            sections.push(format!("# 新手引导（当前阶段有效）\n\n{onboarding}"));
        }
    }
    // 热区：冷本子计数指针（仅当三页冷本子有条目时出现，约 35 token）。
    let counts = uare_storage::notes::note_counts(data_dir, agent_id);
    if counts.total() > 0 {
        sections.push(format!(
            "本地笔记本现有：合作纪事 {} 条、踩坑教训 {} 条、灵感点子 {} 条。回顾旧事、避坑或翻找想法时调用 recall 查阅。",
            counts.journal, counts.lessons, counts.ideas
        ));
    }
    let memory =
        uare_storage::memory::truncate_memory_for_prompt(&read_optional(&root.join("MEMORY.md")));
    if !memory.is_empty() {
        sections.push(format!(
            "# 长期记忆\n\n以下内容供你自然参考，不要逐条复述：\n\n{memory}"
        ));
    }

    Ok(sections.join("\n\n---\n\n"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicU32, Ordering};

    static SEQ: AtomicU32 = AtomicU32::new(0);

    fn temp_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "uare-prompt-{}-{}-{}",
            name,
            std::process::id(),
            SEQ.fetch_add(1, Ordering::SeqCst)
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(dir.join("agents/default")).unwrap();
        fs::write(dir.join("agents/default/SOUL.md"), "我是小芽").unwrap();
        fs::write(
            dir.join("agents/default/agent.toml"),
            "id = \"default\"\nname = \"小芽\"\ndescription = \"\"\ngreeting = \"你好\"\ntags = []\n",
        )
        .unwrap();
        fs::write(dir.join("agents/default/MEMORY.md"), "对方喜欢简短回复").unwrap();
        fs::write(dir.join("agents/default/onboarding.md"), "第一轮问候").unwrap();
        dir
    }

    fn build(
        dir: &Path,
        agent_id: &str,
        completed: bool,
        count: i64,
        model: &str,
    ) -> Result<String, EngineError> {
        let policy = uare_storage::policy::load_policy(dir, agent_id).unwrap_or_default();
        build_system_prompt(dir, agent_id, completed, count, model, &policy)
    }

    #[test]
    fn includes_soul_memory_and_onboarding_for_first_three_messages() {
        let dir = temp_dir("onboarding");
        let prompt = build(&dir, "default", false, 0, "deepseek-flash").unwrap();
        assert!(prompt.contains("我是小芽"));
        assert!(prompt.contains("对方喜欢简短回复"));
        assert!(prompt.contains("第一轮问候"));

        let third = build(&dir, "default", false, 2, "deepseek-flash").unwrap();
        assert!(third.contains("第一轮问候"));

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn third_message_marks_completed_and_stops_injecting() {
        let dir = temp_dir("complete");
        let mut completed = false;
        for round in 0..3 {
            let prompt = build(&dir, "default", completed, round, "deepseek-flash").unwrap();
            assert!(prompt.contains("第一轮问候"), "round {round} should inject");
            if completes_onboarding("default", completed, round) {
                completed = true;
            }
        }
        assert!(completed);
        let after = build(&dir, "default", completed, 3, "deepseek-flash").unwrap();
        assert!(!after.contains("第一轮问候"));
        assert!(!completes_onboarding("default", completed, 3));
        assert!(!completes_onboarding("xiaoman", false, 10));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn onboarding_retires_after_threshold_or_when_completed() {
        let dir = temp_dir("retire");
        let after_three = build(&dir, "default", false, 3, "deepseek-flash").unwrap();
        assert!(!after_three.contains("第一轮问候"));
        assert!(after_three.contains("我是小芽"));

        let completed = build(&dir, "default", true, 0, "deepseek-flash").unwrap();
        assert!(!completed.contains("第一轮问候"));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn non_default_agent_never_gets_onboarding() {
        let dir = temp_dir("xiaoman");
        fs::create_dir_all(dir.join("agents/xiaoman")).unwrap();
        fs::write(dir.join("agents/xiaoman/SOUL.md"), "我是小满").unwrap();
        fs::write(dir.join("agents/xiaoman/onboarding.md"), "不该出现").unwrap();
        let prompt = build(&dir, "xiaoman", false, 0, "gpt-4o-mini").unwrap();
        assert!(prompt.contains("我是小满"));
        assert!(!prompt.contains("不该出现"));
        assert!(build(&dir, "../evil", false, 0, "gpt-4o-mini").is_err());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn identity_line_follows_current_agent_name() {
        let dir = temp_dir("identity");
        let prompt = build(&dir, "default", true, 5, "deepseek-chat").unwrap();
        assert!(prompt.contains("你当前的名字是：小芽。"));
        let soul_at = prompt.find("我是小芽").unwrap();
        let name_at = prompt.find("你当前的名字是：小芽。").unwrap();
        let model_at = prompt.find("底层模型为：").unwrap();
        assert!(soul_at < name_at && name_at < model_at);

        uare_storage::agents::update_agent_name(&dir, "default", "阿团").unwrap();
        let renamed = build(&dir, "default", true, 5, "deepseek-chat").unwrap();
        assert!(renamed.contains("你当前的名字是：阿团。"));
        assert!(!renamed.contains("你当前的名字是：小芽。"));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn system_prompt_layers_cold_to_hot_with_memory_last() {
        let dir = temp_dir("model");
        let prompt = build(&dir, "default", true, 5, "deepseek-chat").unwrap();
        assert!(prompt.contains("当前运行在 uAre 桌面端，底层模型为：deepseek-chat"));
        assert!(prompt.contains("deepseek-chat"));
        assert!(prompt.contains("# 文件权限"));
        assert!(prompt.contains("当前权限模式：仅限专属空间"));
        assert!(prompt.contains("专属工作区："));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn permission_section_reflects_global_scope() {
        let dir = temp_dir("scope");
        uare_storage::policy::set_policy_scope(
            &dir,
            "default",
            uare_storage::policy::PermissionScope::Global,
        )
        .unwrap();
        let prompt = build(&dir, "default", true, 5, "deepseek-chat").unwrap();
        assert!(prompt.contains("当前权限模式：全局可见"));
        assert!(prompt.contains("专属工作区："));
        assert!(prompt.ends_with("对方喜欢简短回复") || prompt.ends_with("长期记忆"));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn honesty_rules_sit_right_after_model_line() {
        let dir = temp_dir("honesty");
        let prompt = build(&dir, "default", true, 5, "deepseek-chat").unwrap();
        let model_at = prompt.find("底层模型为：deepseek-chat").unwrap();
        let honesty_at = prompt.find("# 诚实与边界").unwrap();
        let permission_at = prompt.find("# 文件权限").unwrap();
        assert!(model_at < honesty_at && honesty_at < permission_at);
        assert!(prompt.contains("recall"));
        assert!(prompt.contains("remember"));
        assert!(prompt.contains("run_script"));
        // run_script 引导语必须稳定落在冷区（诚实与边界段内），不破坏前缀缓存。
        let honesty_start = prompt.find("# 诚实与边界").unwrap();
        let run_script_at = prompt.find("run_script").unwrap();
        assert!(run_script_at > honesty_start);
        assert!(prompt[honesty_start..run_script_at].contains("需要批量读取"));
        assert!(prompt.contains("不许编造细节") || prompt.contains("不许编造"));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn notes_pointer_only_appears_when_notes_exist() {
        let dir = temp_dir("notes-pointer");
        let before = build(&dir, "default", true, 5, "deepseek-chat").unwrap();
        assert!(!before.contains("本地笔记本现有"));
        assert!(!dir.join("agents/default/notes").exists());

        fs::create_dir_all(dir.join("agents/default/notes")).unwrap();
        fs::write(
            dir.join("agents/default/notes/journal.md"),
            "- [2026-12-20] 第一次一起发版\n- [2026-12-21] 一起修了更新脚本\n",
        )
        .unwrap();
        fs::write(
            dir.join("agents/default/notes/ideas.md"),
            "- [2026-12-22] 做个本地图表工具\n",
        )
        .unwrap();
        let after = build(&dir, "default", true, 5, "deepseek-chat").unwrap();
        assert!(after.contains("本地笔记本现有：合作纪事 2 条、踩坑教训 0 条、灵感点子 1 条。"));
        assert!(after.contains("调用 recall 查阅"));
        let pointer_at = after.find("本地笔记本现有").unwrap();
        let memory_at = after.find("# 长期记忆").unwrap();
        assert!(pointer_at < memory_at);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn oversized_memory_is_truncated_before_injection() {
        let dir = temp_dir("truncate");
        let long = "很".repeat(2600);
        fs::write(dir.join("agents/default/MEMORY.md"), &long).unwrap();
        let prompt = build(&dir, "default", true, 5, "deepseek-chat").unwrap();
        assert!(prompt.contains("[注：记忆文件超出上限，已截断尾部]"));
        let marker_at = prompt.find("[注：记忆文件超出上限").unwrap();
        let injected = &prompt[prompt.find("# 长期记忆").unwrap()..marker_at];
        assert!(injected.chars().count() <= 2400 + 40);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn skills_are_listed_as_index_without_full_body() {
        let dir = temp_dir("skills");
        let folder = dir.join("skills/writer");
        fs::create_dir_all(&folder).unwrap();
        fs::write(
            folder.join("SKILL.md"),
            "---\nname: writer\ndescription: 把草稿改顺\n---\n这是技能全文正文 SECRET_BODY\n",
        )
        .unwrap();
        let other = dir.join("skills/disabled");
        fs::create_dir_all(&other).unwrap();
        fs::write(
            other.join("SKILL.md"),
            "---\nname: disabled\ndescription: 没启用\n---\nbody\n",
        )
        .unwrap();
        let before = build(&dir, "default", true, 5, "deepseek-chat").unwrap();
        assert!(!before.contains("已启用的技能"));

        uare_storage::policy::set_enabled_skills(&dir, "default", &["writer".to_string()]).unwrap();
        let prompt = build(&dir, "default", true, 5, "deepseek-chat").unwrap();
        assert!(prompt.contains("# 已启用的技能"));
        assert!(prompt.contains("- writer: 把草稿改顺"));
        assert!(prompt.contains("read_skill"));
        assert!(!prompt.contains("SECRET_BODY"));
        assert!(!prompt.contains("disabled"));
        assert!(prompt.contains("- writer: 把草稿改顺"));
        let skill_at = prompt.find("# 已启用的技能").unwrap();
        let memory_at = prompt.find("# 长期记忆").unwrap();
        assert!(skill_at < memory_at);
        let _ = fs::remove_dir_all(&dir);
    }
}
