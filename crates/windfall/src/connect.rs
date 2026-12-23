//! `windfall connect <client>`: copy-paste setup for every AI app that speaks MCP.
//! Windfall runs locally over stdio; nothing listens on the network.

use anyhow::{bail, Result};

fn exe() -> String {
    std::env::current_exe().map(|p| p.display().to_string()).unwrap_or_else(|_| "windfall.exe".into())
}

fn json_exe() -> String {
    exe().replace('\\', "\\\\")
}

fn block(title: &str, body: &str) {
    println!("── {title}\n{body}\n");
}

pub fn print(client: &str) -> Result<()> {
    let exe = exe();
    let jexe = json_exe();
    let json = format!(
        "{{\n  \"mcpServers\": {{\n    \"windfall\": {{\n      \"command\": \"{jexe}\",\n      \"args\": [\"mcp\", \"--mode\", \"background\"]\n    }}\n  }}\n}}"
    );
    let all = client == "all";
    let mut shown = false;
    let mut want = |names: &[&str]| {
        let w = all || names.contains(&client);
        shown |= w;
        w
    };

    if want(&["claude-desktop", "claude"]) {
        block(
            "Claude desktop app",
            &format!("Settings ▸ Developer ▸ Edit Config, then add to %APPDATA%\\Claude\\claude_desktop_config.json:\n{json}\nRestart Claude. Windfall's tools appear under the tools icon."),
        );
    }
    if want(&["claude-code"]) {
        block("Claude Code", &format!("claude mcp add windfall -- \"{exe}\" mcp --mode background"));
    }
    if want(&["codex", "chatgpt-codex"]) {
        block(
            "OpenAI Codex (CLI, IDE, app)",
            &format!(
                "codex mcp add windfall -- \"{exe}\" mcp --mode background\nor add to %USERPROFILE%\\.codex\\config.toml:\n[mcp_servers.windfall]\ncommand = '{exe}'\nargs = [\"mcp\", \"--mode\", \"background\"]"
            ),
        );
    }
    if want(&["gemini", "gemini-cli"]) {
        block(
            "Gemini CLI",
            &format!("gemini mcp add windfall \"{exe}\" mcp --mode background\nor add to %USERPROFILE%\\.gemini\\settings.json:\n{json}\nThen /mcp in Gemini CLI lists Windfall's tools."),
        );
    }
    if want(&["antigravity", "ag", "agy"]) {
        block(
            "Google Antigravity (agy CLI and the app)",
            &format!(
                "agy mcp add windfall \"{exe}\" -- mcp --mode background\nor add to %USERPROFILE%\\.gemini\\config\\mcp_config.json:\n{json}\nIn the app: … ▸ MCP Servers shows Windfall's tools. If the first `agy -p` run reports no windfall tools, run it again: tool discovery finishes after the first turn starts."
            ),
        );
    }
    if want(&["cursor"]) {
        block("Cursor", &format!("Add to %USERPROFILE%\\.cursor\\mcp.json:\n{json}"));
    }
    if want(&["vscode", "copilot"]) {
        block(
            "VS Code (Copilot agent mode)",
            &format!(
                "Add to .vscode\\mcp.json:\n{{\n  \"servers\": {{\n    \"windfall\": {{ \"type\": \"stdio\", \"command\": \"{jexe}\", \"args\": [\"mcp\", \"--mode\", \"background\"] }}\n  }}\n}}"
            ),
        );
    }
    if want(&["chatgpt"]) {
        block(
            "ChatGPT",
            "ChatGPT connectors only reach MCP servers on a public HTTPS address, and a public address for a tool that controls your PC is a risk Windfall does not take for you.\nOn this PC, use Codex (above), which runs MCP servers locally, or let Windfall's own model plan with an OpenAI key: windfall key set OPENAI_API_KEY, then provider = \"openai:<model>\".",
        );
    }
    if want(&["local", "ollama", "lmstudio"]) {
        block(
            "Open-weight models without an agent app",
            "Windfall plans by itself with a local model: install Ollama, `ollama pull qwen3-vl:8b`, then in Settings set the model to ollama:qwen3-vl:8b (or lmstudio:<model> for LM Studio). No key and nothing leaves the PC.",
        );
    }
    if !shown {
        bail!("unknown client {client:?}; try: claude-desktop, claude-code, codex, gemini-cli, antigravity, cursor, vscode, chatgpt, local");
    }
    println!("Modes: --mode dry-run (show only) · background (pointer never moves) · drive (real mouse; needs allow_drive = true). Esc twice stops at any time.");
    Ok(())
}
