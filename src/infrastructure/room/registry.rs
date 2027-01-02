use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
};

use crate::{core::game_id::GameId, infrastructure::room::handle::RoomHandle};

pub type RoomRegistry = Arc<Mutex<HashMap<GameId, Arc<RoomHandle>>>>;
