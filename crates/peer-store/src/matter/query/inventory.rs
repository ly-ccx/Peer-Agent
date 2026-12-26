//! A host inventory has no single caller. Keep the original scope/owner join,
//! then filter the owned rows off-transaction under the same slot and deadline.
use super::*;
type Rows = Vec<(String, String, String)>;

impl MatterStore {
    pub(in crate::matter) fn inventory<T: Send + 'static>(
        &self,
        required: bool,
        query: MatterQuery<Rows>,
        decode: fn(String) -> MatterStoreResult<T>,
    ) -> MatterStoreResult<Vec<T>> {
        let (pool, deadline) = self.route()?;
        let store = self.clone();
        let pinned = pool.clone();
        let (rows,ticket)=pool.bounded(deadline,move|loan|{
            let present=store.present(&pinned)?;
            if store.read_request.as_ref().is_some_and(|req|req.present!=present){return Err(E::Unavailable);}
            if !present{
                if store.present(&pinned)?{return Err(E::Unavailable);}
                return Ok((vec![],pending::Ticket::Missing));
            }
            if required && store.registration.is_none(){return Err(E::Invalid);}
            let rows=loan.scoped(None,|db|{
                erasure::check_pending(db)?;
                (query.0)(&MatterRead{db,scope:"",version:10})
            }).map_err(unavailable)??;
            let resolve=|scope:&str|{
                budget()?;
                store.principal(scope).inspect_err(|_|pinned.registrations.invalidate(scope))
            };
            let mut owners=pending::Owners::new();
            if store.registration.is_some(){
                for (scope,_,_) in &rows{
                    if !owners.contains_key(scope){owners.insert(scope.clone(),resolve(scope)?);}
                }
            }
            let owners=Arc::new(owners);
            let ticket=pinned.registrations.batch(&owners)?;
            let mut authorized=Vec::new();
            for (scope,bot,raw) in rows{
                budget()?;
                if store.registration.is_some() && !matches!(owners.get(&scope),Some(Some((Some(current),_))) if current==&bot){continue;}
                authorized.push(decode(raw)?);
            }
            for (scope,prior) in owners.iter(){
                if &resolve(scope)?!=prior{
                    pinned.registrations.invalidate(scope);
                    return Err(E::Unavailable);
                }
            }
            if !store.present(&pinned)?{return Err(E::Unavailable);}
            Ok((authorized,ticket))
        }).map_err(unavailable)??;
        pool.registrations.accept(&pool, &ticket, deadline)?;
        Ok(rows)
    }
}
