use http::HeaderMap;

#[derive(Debug, PartialEq, Eq)]
pub enum Who { Public, Member, Node(NodeScope), Owner }

impl Who {
    pub fn name(&self) -> &'static str {
        match self {
            Self::Public => "public",
            Self::Member => "member",
            Self::Node(_) => "node",
            Self::Owner => "owner",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NodeScope { Nodes, Cells, VesselLink }

fn token_body(body: &str) -> bool {
    body.len() == 43 && body.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
}

impl NodeScope {
    pub const fn prefix(self) -> &'static str {
        match self {
            Self::Nodes => "nodes_",
            Self::Cells => "cells_",
            Self::VesselLink => "bvl_",
        }
    }

    pub fn of(token: &str) -> Option<Self> {
        [Self::Nodes, Self::Cells, Self::VesselLink].into_iter()
            .find(|scope| token.strip_prefix(scope.prefix()).is_some_and(token_body))
    }

    pub fn accepts(self, token: &str) -> bool {
        match Self::of(token) {
            Some(scope) => self == scope,
            // 旧节点令牌是无前缀的 32 字节 base64url。仍须对上节点表的摘要。
            None => self == Self::Nodes && token_body(token),
        }
    }
}

pub fn bearer(headers: &HeaderMap) -> Option<&str> {
    let (scheme, token) = headers.get("authorization")?.to_str().ok()?.split_once(' ')?;
    scheme.eq_ignore_ascii_case("bearer").then(|| token.trim()).filter(|token| !token.is_empty())
}

#[test]
fn scoped_tokens_are_mutually_exclusive() {
    let scopes = [NodeScope::Nodes, NodeScope::Cells, NodeScope::VesselLink];
    let old = "a".repeat(43);
    for scope in scopes {
        for presented in scopes {
            assert_eq!(scope.accepts(&format!("{}{old}", presented.prefix())), scope == presented);
        }
        assert_eq!(scope.accepts(&old), scope == NodeScope::Nodes);
        assert!(!scope.accepts("bm_member"));
        assert!(!scope.accepts("nodes_short"));
    }
    assert_eq!(Who::Node(NodeScope::Nodes).name(), "node");
}

#[test]
fn prefix_collisions_on_legacy_node_tokens_do_not_change_their_scope() {
    let scopes = [NodeScope::Nodes, NodeScope::Cells, NodeScope::VesselLink];
    for apparent in scopes {
        let prefix = apparent.prefix();
        let legacy = format!("{prefix}{}", "a".repeat(43 - prefix.len()));
        assert_eq!(NodeScope::of(&legacy), None);
        for scope in scopes {
            assert_eq!(scope.accepts(&legacy), scope == NodeScope::Nodes, "{prefix}");
        }
        let malformed = format!("{prefix}{}!", "a".repeat(42));
        assert_eq!(NodeScope::of(&malformed), None);
    }
}
