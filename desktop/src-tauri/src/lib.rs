pub mod acceptance;
pub mod agy;
pub mod brain;
pub mod bundle_handover;
pub mod card_tools;
pub mod cell_link;
pub mod desk;
pub mod discover;
pub mod egress;
pub mod git;
pub mod guard;
pub mod health;
pub mod local_clean;
pub mod local_mcp;
pub mod loopback;
pub mod net;
pub mod orca;
pub mod osc;
pub mod pow;
pub mod prisoner;
mod process;
pub mod terminal;
pub mod vessel;
pub mod vessel_client;

pub fn random_token<const N: usize>() -> std::io::Result<String> {
    let mut bytes = [0; N];
    getrandom::fill(&mut bytes).map_err(|error| std::io::Error::other(error.to_string()))?;
    Ok(hex::encode(bytes))
}
