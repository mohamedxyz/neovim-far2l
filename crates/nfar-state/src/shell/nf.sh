# nf: run nfar, then go to the folder it was left in.
# `function nf` rather than `nf()`, which an alias of that name would break.
function nf {
    local tmp dir rc=0
    tmp=$(command mktemp "${TMPDIR:-/tmp}/nf.XXXXXX") || return
    command nfar --cd-file "$tmp" "$@" || rc=$?
    dir=
    if [ -s "$tmp" ]; then
        # The x keeps newlines at the end of the name, which $(...) would strip.
        dir=$(command cat "$tmp" && builtin printf x) || dir=
        dir=${dir%x}
    fi
    command rm -f -- "$tmp"
    if [ -d "$dir" ] && ! [ "$dir" -ef . ]; then
        builtin cd -- "$dir" || :
    fi
    return "$rc"
}
