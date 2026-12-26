//! Writer validation reads its own transaction. Previews use only the
//! corresponding owned proof, never a later snapshot or a fallback read.
use super::*;
use peer_store::matter::{MatterStoreResult as Stored, ReviewSnapshot};

type Steps = Vec<(String, i64, String, Value)>;
macro_rules! source {
    ($($op:ident($($arg:ident:$ty:ty),*) -> $out:ty;)*) => {
        pub(super) trait ReviewSource {
            $(fn $op(&self,$($arg:$ty),*)->Stored<$out>;)*
        }
        impl ReviewSource for ReviewSnapshot {
            $(fn $op(&self,$($arg:$ty),*)->Stored<$out>{ReviewSnapshot::$op(self,$($arg),*)})*
        }
        impl ReviewSource for MatterRead<'_> {
            $(fn $op(&self,$($arg:$ty),*)->Stored<$out>{MatterRead::$op(self,$($arg),*)})*
        }
        impl ReviewSource for MatterWrite<'_> {
            $(fn $op(&self,$($arg:$ty),*)->Stored<$out>{MatterRead::$op(self,$($arg),*)})*
        }
    }
}
source! {
    get(id:&str)->Value;
    run(id:&str,session:&str,epoch:u64)->Value;
    runs(id:&str,offset:u32,limit:u32,live:bool)->Vec<Value>;
    current_result(id:&str,revision:&str)->bool;
    worker_snapshot(plan:&str,run:&str)->Option<Value>;
    decision_receipt(id:&str,key:&str)->Option<Value>;
    require_never_dispatched(id:&str)->();
    foreground_tool_steps(id:Option<&str>,refs:&[String])->Steps;
    has_unsettled_execution(id:&str)->bool;
    has_dispatch_intent(id:&str)->bool;
}
