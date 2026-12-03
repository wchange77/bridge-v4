pub(super) fn sensitive_component(name: &str) -> bool {
    let name = name.trim_end_matches(['.', ' ']).to_ascii_lowercase();
    matches!(name.as_str(),
        ".env" | ".ssh" | ".aws" | ".gemini" | ".gnupg" | ".kube" | ".azure" | ".gcloud"
        | ".codex" | ".claude" | ".git" | ".git-credentials" | ".netrc" | ".npmrc" | ".pypirc"
        | ".config" | ".docker" | ".password-store" | "keychains"
        | "credentials" | "credentials.json" | "oauth_creds.json" | "auth.json" | "secrets"
        | "git-priv" | "private-repos" | "台下" | "■■")
        || name.starts_with(".env.") || name.starts_with("id_")
        || name.starts_with("台下") || name.contains("■■")
        || [".pem", ".key", ".p12", ".pfx", ".kdbx"].iter().any(|ext| name.ends_with(ext))
}
