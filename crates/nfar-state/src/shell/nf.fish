# nf: run nfar, then go to the folder it was left in.
function nf --description 'Run nfar, then go to the folder it was left in'
    set -l base /tmp
    test -n "$TMPDIR"; and set base $TMPDIR
    set -l tmp (command mktemp $base/nf.XXXXXX); or return
    command nfar --cd-file $tmp $argv
    set -l rc $status
    set -l dir
    # Up to a NUL, so that newlines in the name stay.
    test -s $tmp; and read --null dir <$tmp
    command rm -f -- $tmp
    if test -n "$dir"; and test -d "$dir"
        set -l there (builtin realpath -- $dir | string collect --no-trim-newlines)
        set -l here (builtin realpath -- . | string collect --no-trim-newlines)
        test "$there" != "$here"; and builtin cd -- $dir
    end
    return $rc
end
