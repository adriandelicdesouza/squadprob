//! squadprob core: Squad map data, the live match session, the enemy presence model and the frame
//! cache that keeps scrubbing smooth. No UI, no I/O beyond parsing.

pub mod attack_cones;
pub mod bearing;
pub mod data;
pub mod emplacement;
pub mod factions;
pub mod field;
pub mod flags;
pub mod fobhunt;
pub mod fobmodel;
pub mod frames;
pub mod grid;
pub mod mortar;
pub mod navmesh;
pub mod plan;
pub mod precomputed;
pub mod reach;
pub mod roads;
pub mod route;
pub mod refine;
pub mod rules;
pub mod scenario;
pub mod session;
pub mod sight;
pub mod stamina;
pub mod stats;
pub mod supply;
pub mod terrain;
pub mod topo;
pub mod vehicles;
pub mod viewshed;
pub mod water;
