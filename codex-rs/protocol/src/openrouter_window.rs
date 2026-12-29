//! The Router shares one context between prompt and completion.
#[cfg(verus_keep_ghost)]
use vstd::prelude::*;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[cfg_attr(verus_keep_ghost, verus_verify)]
pub struct Budget {
    pub input: i64,
    pub output: i64,
}

#[cfg_attr(verus_keep_ghost, verus_spec(b =>
    ensures
        #![verifier::proof_note("A nonempty partition fits both caps and maximizes remaining prompt space")]
        b.is_some() <==> context >= 8 && prompt > 0 && completion > 0,
        match b {
            Some(w) => {
                &&& 0 < w.output <= completion
                &&& w.output <= context / 8
                &&& (w.output == completion || w.output == context / 8)
                &&& 0 < w.input <= prompt
                &&& w.input + w.output <= context
                &&& (w.input == prompt || w.input + w.output == context)
            },
            None => true,
        },
))]
pub fn partition(context: i64, prompt: i64, completion: i64) -> Option<Budget> {
    if context < 8 || prompt <= 0 || completion <= 0 {
        return None;
    }
    let output = completion.min(context / 8);
    Some(Budget {
        input: prompt.min(context - output),
        output,
    })
}
