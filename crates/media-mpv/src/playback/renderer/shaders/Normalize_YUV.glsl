//!HOOK LUMA
//!BIND HOOKED
//!DESC Normalize Luma
//!COMPONENTS 1
vec4 hook() { return HOOKED_tex(HOOKED_pos); }

//!HOOK CHROMA
//!BIND HOOKED
//!DESC Normalize Chroma
//!COMPONENTS 2
vec4 hook() { return HOOKED_tex(HOOKED_pos); }
