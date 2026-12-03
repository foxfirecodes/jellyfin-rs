use super::{ApiResult, ExtractState, Json, Path, Scope, State, check_user, library};
use crate::catalog::{Catalog, ExtraType, Item, Kind};
use serde_json::{Value, json};

pub(super) fn metadata(catalog: &Catalog, item: &Item, data: &mut Value) {
    match item.kind {
        Kind::Extra(kind, _) => {
            data["ExtraType"] = json!(kind);
            data["OwnerId"] = json!(item.parent_id);
        }
        Kind::Movie(_) | Kind::Series => {
            let (trailers, features) =
                catalog
                    .extras(item)
                    .fold((0, 0), |(trailer, feature), extra| {
                        if matches!(extra.kind, Kind::Extra(ExtraType::Trailer, _)) {
                            (trailer + 1, feature)
                        } else {
                            (trailer, feature + 1)
                        }
                    });
            data["LocalTrailerCount"] = json!(trailers);
            data["SpecialFeatureCount"] = json!(features);
        }
        _ => {}
    }
}

pub(super) async fn local_trailers(
    ExtractState(state): ExtractState<State>,
    scope: Scope,
    Path(id): Path<String>,
) -> ApiResult<Json<Vec<Value>>> {
    list(&state, &scope, &id, true)
}

pub(super) async fn special_features(
    ExtractState(state): ExtractState<State>,
    scope: Scope,
    Path(id): Path<String>,
) -> ApiResult<Json<Vec<Value>>> {
    list(&state, &scope, &id, false)
}

pub(super) async fn user_local_trailers(
    ExtractState(state): ExtractState<State>,
    scope: Scope,
    Path((user, id)): Path<(String, String)>,
) -> ApiResult<Json<Vec<Value>>> {
    check_user(&user, &scope.session.account)?;
    list(&state, &scope, &id, true)
}

pub(super) async fn user_special_features(
    ExtractState(state): ExtractState<State>,
    scope: Scope,
    Path((user, id)): Path<(String, String)>,
) -> ApiResult<Json<Vec<Value>>> {
    check_user(&user, &scope.session.account)?;
    list(&state, &scope, &id, false)
}

fn list(state: &State, scope: &Scope, id: &str, trailers: bool) -> ApiResult<Json<Vec<Value>>> {
    let item = scope.item(id)?;
    if !matches!(item.kind, Kind::Movie(_) | Kind::Series) {
        return Ok(Json(Vec::new()));
    }
    let history = state.0.store.watch(&scope.session.account.id)?;
    let mut extras: Vec<_> = scope
        .catalog
        .extras(item)
        .filter(|extra| {
            scope.visible(extra)
                && matches!(extra.kind, Kind::Extra(ExtraType::Trailer, _)) == trailers
        })
        .collect();
    extras.sort_by(|a, b| (a.sort_title(), &a.id).cmp(&(b.sort_title(), &b.id)));
    Ok(Json(
        extras
            .into_iter()
            .map(|extra| {
                library::dto(
                    &scope.catalog,
                    &state.0.store.server_id,
                    extra,
                    &history,
                    None,
                    scope.session.account.download,
                )
            })
            .collect(),
    ))
}
