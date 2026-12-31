use engine::web::Router;
use engine::{AppResult, MongoDb};

use crate::http;
use crate::services::UserService;
use crate::stores::UserStore;

#[derive(Clone)]
pub struct AppContext {
    pub users: UserService,
}

engine::provide!(AppContext => users: UserService);

impl AppContext {
    pub async fn init(db: &MongoDb) -> AppResult<Self> {
        let user_store = UserStore::new(db);
        user_store.init_indexes().await?;

        Ok(Self { users: UserService::new(user_store) })
    }
}

pub fn router(state: AppContext) -> Router {
    let api_v1 = Router::new().nest("/users", http::users::routes()).with_state(state);
    Router::new().nest("/api/v1", api_v1)
}
