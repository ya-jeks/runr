# Bash completion for runr

# Get list of services from runr API
_runr_services() {
    runr list-services --no-header 2>/dev/null | awk '{print $1}'
}

# Get list of timers from runr API
_runr_timers() {
    runr list-timers --no-header 2>/dev/null | awk '{print $1}'
}

# Get list of all units (services + timers)
_runr_units() {
    runr list-units --no-header 2>/dev/null | awk '{print $1}'
}

# Get list of background service IDs
_runr_background_ids() {
    runr background list --no-header 2>/dev/null | awk '{print $1}'
}

# Common options present in most commands
_runr_common_opts() {
    echo "-h --help --http-listen-api --log-level --no-header --quiet -q --color"
}

# Complete log-level values
_runr_log_levels() {
    echo "info debug warn error"
}

# Complete color modes
_runr_color_modes() {
    echo "auto always never"
}

# Complete shell types for completion command
_runr_shells() {
    echo "bash zsh fish powershell elvish"
}

# Complete kill signals
_runr_signals() {
    echo "term kill int hup"
}

# Complete kill scopes
_runr_scopes() {
    echo "main group"
}

# Complete unit types
_runr_unit_types() {
    echo "service timer"
}

_runr() {
    local cur prev words cword
    _init_completion 2>/dev/null || {
        COMPREPLY=()
        cur="${COMP_WORDS[COMP_CWORD]}"
        prev="${COMP_WORDS[COMP_CWORD-1]}"
        words=("${COMP_WORDS[@]}")
        cword=$COMP_CWORD
    }

    # Main commands
    local commands="supervisor start stop restart reload kill log enable disable status list-services list-timers timer-history list-units list list-cgroups daemon-reload healthz readyz info show cat is-active is-failed is-enabled background completion help"
    
    # Background subcommands
    local bg_commands="run list status log remove stop kill help"

    # Handle common option arguments
    case "${prev}" in
        --http-listen-api)
            COMPREPLY=($(compgen -f -- "${cur}"))
            return 0
            ;;
        --log-level)
            COMPREPLY=($(compgen -W "$(_runr_log_levels)" -- "${cur}"))
            return 0
            ;;
        --type|--kind)
            COMPREPLY=($(compgen -W "$(_runr_unit_types)" -- "${cur}"))
            return 0
            ;;
        --sig)
            COMPREPLY=($(compgen -W "$(_runr_signals)" -- "${cur}"))
            return 0
            ;;
        --scope)
            COMPREPLY=($(compgen -W "$(_runr_scopes)" -- "${cur}"))
            return 0
            ;;
        --color)
            COMPREPLY=($(compgen -W "$(_runr_color_modes)" -- "${cur}"))
            return 0
            ;;
        --state)
            COMPREPLY=($(compgen -W "running stopped failed starting stopping backoff" -- "${cur}"))
            return 0
            ;;
        -n|--lines)
            # Number, no completion
            return 0
            ;;
    esac

    # Determine command context
    local cmd=""
    local subcmd=""
    local i=1
    while [[ $i -lt $cword ]]; do
        local word="${words[$i]}"
        case "$word" in
            -*)
                # Skip options and their arguments
                case "$word" in
                    --http-listen-api|--log-level|--type|--kind|--sig|--scope|--color|--state|--syslog-conf|--kill-timeout|-n|--lines|--log-dir|--cgroup-dir|--proc-dir|--user|--group|--env|--cwd|--cgroup-procs-path)
                        ((i++))
                        ;;
                esac
                ;;
            *)
                if [[ -z "$cmd" ]]; then
                    cmd="$word"
                elif [[ -z "$subcmd" ]]; then
                    subcmd="$word"
                fi
                ;;
        esac
        ((i++))
    done

    # No command yet - complete commands
    if [[ -z "$cmd" ]]; then
        if [[ "${cur}" == -* ]]; then
            COMPREPLY=($(compgen -W "$(_runr_common_opts)" -- "${cur}"))
        else
            COMPREPLY=($(compgen -W "${commands}" -- "${cur}"))
        fi
        return 0
    fi

    # Command-specific completions
    case "$cmd" in
        # Commands that take service names
        start|stop|restart)
            if [[ "${cur}" == -* ]]; then
                COMPREPLY=($(compgen -W "$(_runr_common_opts)" -- "${cur}"))
            else
                COMPREPLY=($(compgen -W "$(_runr_units)" -- "${cur}"))
            fi
            ;;
        
        reload|kill|log)
            if [[ "${cur}" == -* ]]; then
                local opts="$(_runr_common_opts)"
                case "$cmd" in
                    kill) opts="$opts --sig --scope" ;;
                    log) opts="$opts -n --lines -f --follow" ;;
                esac
                COMPREPLY=($(compgen -W "$opts" -- "${cur}"))
            else
                COMPREPLY=($(compgen -W "$(_runr_services)" -- "${cur}"))
            fi
            ;;
        
        enable|disable)
            if [[ "${cur}" == -* ]]; then
                COMPREPLY=($(compgen -W "$(_runr_common_opts) --now" -- "${cur}"))
            else
                COMPREPLY=($(compgen -W "$(_runr_units)" -- "${cur}"))
            fi
            ;;
        
        cat|is-active|is-failed|is-enabled)
            if [[ "${cur}" == -* ]]; then
                COMPREPLY=($(compgen -W "$(_runr_common_opts)" -- "${cur}"))
            else
                COMPREPLY=($(compgen -W "$(_runr_units)" -- "${cur}"))
            fi
            ;;

        status|show)
            if [[ "${cur}" == -* ]]; then
                COMPREPLY=($(compgen -W "$(_runr_common_opts) --json" -- "${cur}"))
            else
                COMPREPLY=($(compgen -W "$(_runr_services)" -- "${cur}"))
            fi
            ;;

        # Commands with --json option
        list-services|list-timers)
            COMPREPLY=($(compgen -W "$(_runr_common_opts) --json --state" -- "${cur}"))
            ;;

        list-cgroups|info)
            COMPREPLY=($(compgen -W "$(_runr_common_opts) --json" -- "${cur}"))
            ;;

        list-units|list)
            COMPREPLY=($(compgen -W "$(_runr_common_opts) --json --type --state" -- "${cur}"))
            ;;
        
        timer-history)
            if [[ "${cur}" == -* ]]; then
                COMPREPLY=($(compgen -W "$(_runr_common_opts)" -- "${cur}"))
            else
                COMPREPLY=($(compgen -W "$(_runr_timers)" -- "${cur}"))
            fi
            ;;
        
        # Commands without extra options
        daemon-reload|healthz|readyz)
            COMPREPLY=($(compgen -W "$(_runr_common_opts)" -- "${cur}"))
            ;;
        
        # Supervisor command
        supervisor)
            if [[ "${cur}" == -* ]]; then
                COMPREPLY=($(compgen -W "$(_runr_common_opts) --log-dir --log-follow-timeout-ms --log-follow-interval-ms --log-buffer-size --cgroup-dir --proc-dir --syslog-conf" -- "${cur}"))
            else
                COMPREPLY=($(compgen -d -- "${cur}"))
            fi
            ;;
        
        # Completion command
        completion)
            COMPREPLY=($(compgen -W "$(_runr_shells)" -- "${cur}"))
            ;;
        
        # Background subcommands
        background)
            if [[ -z "$subcmd" ]]; then
                if [[ "${cur}" == -* ]]; then
                    COMPREPLY=($(compgen -W "$(_runr_common_opts)" -- "${cur}"))
                else
                    COMPREPLY=($(compgen -W "${bg_commands}" -- "${cur}"))
                fi
            else
                case "$subcmd" in
                    run)
                        COMPREPLY=($(compgen -W "$(_runr_common_opts) --user --group --env --cwd --cgroup-procs-path --json --kill-timeout" -- "${cur}"))
                        ;;
                    list)
                        COMPREPLY=($(compgen -W "$(_runr_common_opts) --json" -- "${cur}"))
                        ;;
                    status)
                        if [[ "${cur}" == -* ]]; then
                            COMPREPLY=($(compgen -W "$(_runr_common_opts) --json" -- "${cur}"))
                        else
                            COMPREPLY=($(compgen -W "$(_runr_background_ids)" -- "${cur}"))
                        fi
                        ;;
                    log|remove|stop|kill)
                        if [[ "${cur}" == -* ]]; then
                            local opts="$(_runr_common_opts)"
                            if [[ "$subcmd" == "kill" ]]; then
                                opts="$opts --sig --scope"
                            fi
                            COMPREPLY=($(compgen -W "$opts" -- "${cur}"))
                        else
                            COMPREPLY=($(compgen -W "$(_runr_background_ids)" -- "${cur}"))
                        fi
                        ;;
                    help)
                        COMPREPLY=($(compgen -W "${bg_commands}" -- "${cur}"))
                        ;;
                esac
            fi
            ;;
        
        # Help command
        help)
            if [[ -z "$subcmd" ]]; then
                COMPREPLY=($(compgen -W "${commands}" -- "${cur}"))
            elif [[ "$subcmd" == "background" ]]; then
                COMPREPLY=($(compgen -W "${bg_commands}" -- "${cur}"))
            fi
            ;;
    esac

    return 0
}

complete -F _runr runr

# ============================================================================
# Systemctl compatibility mode completion
# ============================================================================

# Get list of services for systemctl mode (reuses runr helper)
_systemctl_runr_services() {
    runr list-services --no-header 2>/dev/null | awk '{print $1}'
}

# Systemctl show properties
_systemctl_runr_properties() {
    echo "Id Names Type ActiveState SubState MainPID ControlPID ExecMainPID ExecMainStartTimestamp MemoryCurrent MemoryPeak CPUUsageNSec NRestarts Restart RestartUSec ExecStart KillMode TimeoutStopUSec TimeoutStartUSec User Group WorkingDirectory"
}

_systemctl_runr() {
    local cur prev words cword
    _init_completion 2>/dev/null || {
        COMPREPLY=()
        cur="${COMP_WORDS[COMP_CWORD]}"
        prev="${COMP_WORDS[COMP_CWORD-1]}"
        words=("${COMP_WORDS[@]}")
        cword=$COMP_CWORD
    }

    # Main commands
    local commands="status start stop reload cat show kill daemon-reload"

    # Handle option arguments
    case "${prev}" in
        --http-listen-api)
            COMPREPLY=($(compgen -f -- "${cur}"))
            return 0
            ;;
        -n|--lines)
            # Number, no completion
            return 0
            ;;
        -p|--property)
            COMPREPLY=($(compgen -W "$(_systemctl_runr_properties)" -- "${cur}"))
            return 0
            ;;
        -s|--signal)
            COMPREPLY=($(compgen -W "HUP INT TERM KILL" -- "${cur}"))
            return 0
            ;;
    esac

    # Determine command context
    local cmd=""
    local i=1
    while [[ $i -lt $cword ]]; do
        local word="${words[$i]}"
        case "$word" in
            -*)
                # Skip options and their arguments
                case "$word" in
                    --http-listen-api|-n|--lines|-p|--property|-s|--signal)
                        ((i++))
                        ;;
                esac
                ;;
            *)
                if [[ -z "$cmd" ]]; then
                    cmd="$word"
                fi
                ;;
        esac
        ((i++))
    done

    # No command yet - complete commands
    if [[ -z "$cmd" ]]; then
        if [[ "${cur}" == -* ]]; then
            COMPREPLY=($(compgen -W "-h --help --http-listen-api" -- "${cur}"))
        else
            COMPREPLY=($(compgen -W "${commands}" -- "${cur}"))
        fi
        return 0
    fi

    # Command-specific completions
    case "$cmd" in
        status)
            if [[ "${cur}" == -* ]]; then
                COMPREPLY=($(compgen -W "-h --help --http-listen-api -n --lines" -- "${cur}"))
            else
                COMPREPLY=($(compgen -W "$(_systemctl_runr_services)" -- "${cur}"))
            fi
            ;;
        
        start|stop)
            if [[ "${cur}" == -* ]]; then
                COMPREPLY=($(compgen -W "-h --help --http-listen-api --no-block" -- "${cur}"))
            else
                COMPREPLY=($(compgen -W "$(_systemctl_runr_services)" -- "${cur}"))
            fi
            ;;

        reload|cat)
            if [[ "${cur}" == -* ]]; then
                COMPREPLY=($(compgen -W "-h --help --http-listen-api" -- "${cur}"))
            else
                COMPREPLY=($(compgen -W "$(_systemctl_runr_services)" -- "${cur}"))
            fi
            ;;

        daemon-reload)
            COMPREPLY=($(compgen -W "-h --help --http-listen-api" -- "${cur}"))
            ;;

        show)
            if [[ "${cur}" == -* ]]; then
                COMPREPLY=($(compgen -W "-h --help --http-listen-api -p --property" -- "${cur}"))
            else
                COMPREPLY=($(compgen -W "$(_systemctl_runr_services)" -- "${cur}"))
            fi
            ;;
        
        kill)
            if [[ "${cur}" == -* ]]; then
                COMPREPLY=($(compgen -W "-h --help --http-listen-api -s --signal" -- "${cur}"))
            else
                COMPREPLY=($(compgen -W "$(_systemctl_runr_services)" -- "${cur}"))
            fi
            ;;
    esac

    return 0
}

complete -F _systemctl_runr systemctl

# ============================================================================
# Journalctl compatibility mode completion
# ============================================================================

# Get list of services for journalctl mode (reuses runr helper)
_journalctl_runr_services() {
    runr list-services --no-header 2>/dev/null | awk '{print $1}'
}

_journalctl_runr() {
    local cur prev words cword
    _init_completion 2>/dev/null || {
        COMPREPLY=()
        cur="${COMP_WORDS[COMP_CWORD]}"
        prev="${COMP_WORDS[COMP_CWORD-1]}"
        words=("${COMP_WORDS[@]}")
        cword=$COMP_CWORD
    }

    # Handle option arguments
    case "${prev}" in
        --http-listen-api)
            COMPREPLY=($(compgen -f -- "${cur}"))
            return 0
            ;;
        -n|--lines)
            # Number, no completion
            return 0
            ;;
        -u|--unit)
            COMPREPLY=($(compgen -W "$(_journalctl_runr_services)" -- "${cur}"))
            return 0
            ;;
    esac

    # Complete options and unit names
    if [[ "${cur}" == -* ]]; then
        COMPREPLY=($(compgen -W "-h --help --http-listen-api -f --follow -n --lines -u --unit -x --catalog -e --pager-end" -- "${cur}"))
    else
        # If no -u specified yet, suggest it
        local has_unit=false
        local unit_count=0
        for word in "${words[@]}"; do
            if [[ "$word" == "-u" || "$word" == "--unit" ]]; then
                has_unit=true
                ((unit_count++))
            fi
        done
        # Always suggest -u if we want to allow multiple units, 
        # but also suggest other flags and services.
        COMPREPLY=($(compgen -W "-u --unit -f --follow -n --lines -x -e" -- "${cur}"))
    fi

    return 0
}

complete -F _journalctl_runr journalctl

# ============================================================================
# Systemd-run compatibility mode completion
# ============================================================================

_systemd_run_runr() {
    local cur prev words cword
    _init_completion 2>/dev/null || {
        COMPREPLY=()
        cur="${COMP_WORDS[COMP_CWORD]}"
        prev="${COMP_WORDS[COMP_CWORD-1]}"
        words=("${COMP_WORDS[@]}")
        cword=$COMP_CWORD
    }

    # Handle option arguments
    case "${prev}" in
        --http-listen-api)
            COMPREPLY=($(compgen -f -- "${cur}"))
            return 0
            ;;
        --unit)
            COMPREPLY=($(compgen -W "$(_runr_background_ids)" -- "${cur}"))
            return 0
            ;;
        -t|--type)
            COMPREPLY=($(compgen -W "simple oneshot" -- "${cur}"))
            return 0
            ;;
    esac

    # Complete options
    if [[ "${cur}" == -* ]]; then
        COMPREPLY=($(compgen -W "-h --help --http-listen-api --wait --unit -q --quiet --no-ask-password --collect -t --type" -- "${cur}"))
    else
        # Fallback to file completion for the command part
        COMPREPLY=($(compgen -f -- "${cur}"))
    fi

    return 0
}

complete -F _systemd_run_runr systemd-run
