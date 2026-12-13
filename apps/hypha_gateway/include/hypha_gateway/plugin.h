#ifndef HYPHA_GATEWAY_PLUGIN_H
#define HYPHA_GATEWAY_PLUGIN_H

/*
 * The plugin interface of the fieldbus gateway (docs/gateway.md). The gateway core is the
 * Rust static library `hypha_gateway`. An adapter process links it, describes its bridges
 * or drivers with the tables below, and calls hypha_gateway_run() from main().
 *
 * No SDK type appears here, and an adapter process must not load the C++ SDK: the static
 * library holds the node runtime, and one process uses one SDK.
 *
 * Every text is a pointer and a size in bytes, UTF-8, with no terminating NUL. A text the
 * gateway gives is valid until the function that received it returns. One thread calls
 * every function of a table, and calls into the gateway only from inside those functions.
 */

#include <stdbool.h>
#include <stddef.h>
#include <stdint.h>

#ifdef __cplusplus
extern "C" {
#endif

/* The revision of this interface. hypha_gateway_run() refuses a table of another one. */
#define HYPHA_GATEWAY_PLUGIN_REVISION 1u

/* Statuses. 1 to 3 are the causes of a refused route or bridge. */
#define HYPHA_GATEWAY_OK 0
#define HYPHA_GATEWAY_CONFIG 1 /* The manifest or the route is wrong. No restart helps. */
#define HYPHA_GATEWAY_NOT_READY 2 /* No live stream on the topic yet. The route waits. */
#define HYPHA_GATEWAY_BACKEND 3 /* The bus, the OS or the stack refused. A restart may help. */
#define HYPHA_GATEWAY_INVALID_ARGUMENT 4 /* A null pointer, an unknown id, the wrong direction. */
#define HYPHA_GATEWAY_REFUSED 5 /* publish: the plan refused the dataset. It was counted. */
#define HYPHA_GATEWAY_WAITING 6 /* output: no accepted bus message yet. */
#define HYPHA_GATEWAY_STALE 7 /* output: the bus input is silent. Counted as stale. */
#define HYPHA_GATEWAY_STAGNANT 8 /* output: the alive field stands. Counted as stale. */

/* Health levels, as diagnostic_msgs/DiagnosticStatus. ERROR and STALE degrade the node. */
#define HYPHA_GATEWAY_LEVEL_OK 0
#define HYPHA_GATEWAY_LEVEL_WARN 1
#define HYPHA_GATEWAY_LEVEL_ERROR 2
#define HYPHA_GATEWAY_LEVEL_STALE 3

/* The endpoint manager, for the duration of one table call. */
typedef struct HyphaGatewayHost HyphaGatewayHost;
/* One route of the manifest, for the duration of one add call. */
typedef struct HyphaGatewayRoute HyphaGatewayRoute;
/* The strict reader of a route's endpoint parameters. */
typedef struct HyphaGatewayParams HyphaGatewayParams;
/* Where a table function writes the reason of its refusal. */
typedef struct HyphaGatewayReason HyphaGatewayReason;
/* Where a bridge writes its health. */
typedef struct HyphaGatewayCheck HyphaGatewayCheck;

typedef struct HyphaGatewayText
{
    const char* data;
    size_t      size;
} HyphaGatewayText;

#define HYPHA_GATEWAY_DIRECTION_IN 0 /* Fieldbus to bus: the route publishes. */
#define HYPHA_GATEWAY_DIRECTION_OUT 1 /* Bus to fieldbus: the route subscribes. */

typedef struct HyphaGatewayRouteInfo
{
    HyphaGatewayText name;
    HyphaGatewayText topic;
    HyphaGatewayText kind; /* endpoint.kind */
    uint8_t          direction;
    bool             big_endian;
    size_t dataset_size; /* As the manifest names it; 0 when the plan packs the message. */
    size_t min_len; /* The least datagram length taken; 0 for exactly dataset_size. */
    size_t field_count;
} HyphaGatewayRouteInfo;

typedef struct HyphaGatewayFieldInfo
{
    HyphaGatewayText msg; /* The message field's path. */
    HyphaGatewayText address; /* The field's `address`; data is NULL when it has none. */
    size_t           offset; /* The first byte of the field's container in the dataset. */
    size_t           size; /* The container's bytes. */
    uint32_t         bit; /* The first bit of a bit field. */
    uint32_t         bits; /* The width of a bit field; 0 for the whole container. */
} HyphaGatewayFieldInfo;

/* The counters of one route. Each only grows. */
typedef struct HyphaGatewayCounters
{
    uint64_t received; /* Bus messages an outgoing route translated. */
    uint64_t forwarded; /* Messages or datasets translated and passed on. */
    uint64_t refused; /* Inputs refused: size, integrity, range, a fieldbus error. */
    uint64_t stale; /* Cycles a route held back: its input was silent or stagnant. */
} HyphaGatewayCounters;

#define HYPHA_GATEWAY_COUNT_FORWARDED 0
#define HYPHA_GATEWAY_COUNT_REFUSED 1
#define HYPHA_GATEWAY_COUNT_STALE 2

/* --- What a table function calls ------------------------------------------------- */

/* Write the reason of a refusal. A second call replaces the first. */
void hypha_gateway_reason_set(HyphaGatewayReason* reason, const char* text, size_t size);
/* Write the reason "route `name`: text". */
void hypha_gateway_route_refuse(
    const HyphaGatewayRoute* route, HyphaGatewayReason* reason, const char* text, size_t size
);
/* Write a bridge's health. An empty name reads as "bridge/<kind>". */
void hypha_gateway_check_set(
    HyphaGatewayCheck* check,
    uint8_t            level,
    const char*        name,
    size_t             name_size,
    const char*        message,
    size_t             message_size
);

/* The route's settings. False for a null pointer. */
bool hypha_gateway_route_info(const HyphaGatewayRoute* route, HyphaGatewayRouteInfo* info);
/* Field `index` of the route. False for a null pointer or an index past the last field. */
bool hypha_gateway_route_field(
    const HyphaGatewayRoute* route, size_t index, HyphaGatewayFieldInfo* field
);

/*
 * The strict reader of the route's `[routes.endpoint]` parameters, for the bridge of
 * `kind`. A getter returns false when the key is absent or refused, and the reader keeps
 * the first refusal: read no value as valid before hypha_gateway_params_finish() returned
 * HYPHA_GATEWAY_OK. finish() frees the reader; call it exactly once, before add returns.
 */
HyphaGatewayParams*
hypha_gateway_params_open(const HyphaGatewayRoute* route, const char* kind, size_t kind_size);
bool hypha_gateway_params_string(
    HyphaGatewayParams* params,
    const char*         key,
    size_t              key_size,
    bool                required,
    HyphaGatewayText*   value
);
bool hypha_gateway_params_int(
    HyphaGatewayParams* params,
    const char*         key,
    size_t              key_size,
    int64_t             min,
    int64_t             max,
    bool                required,
    int64_t*            value
);
/* An integer is a number too. */
bool hypha_gateway_params_float(
    HyphaGatewayParams* params, const char* key, size_t key_size, double* value
);
bool hypha_gateway_params_bool(
    HyphaGatewayParams* params, const char* key, size_t key_size, bool* value
);
/* HYPHA_GATEWAY_OK, or HYPHA_GATEWAY_CONFIG with the first refusal or an unread key. */
int32_t hypha_gateway_params_finish(HyphaGatewayParams* params, HyphaGatewayReason* reason);

/*
 * Compile the route against the schema of its topic's live stream and open its bus
 * endpoint. Returns OK and the route's id, or CONFIG, NOT_READY or BACKEND with the reason
 * written: return that status from add.
 */
int32_t hypha_gateway_endpoint_open(
    HyphaGatewayHost* host, const HyphaGatewayRoute* route, uint64_t* id, HyphaGatewayReason* reason
);
/* Close the route's bus endpoint. False for an unknown id. */
bool hypha_gateway_endpoint_close(HyphaGatewayHost* host, uint64_t id);
/* The bytes of the route's dataset, 0 for an unknown id. */
size_t hypha_gateway_endpoint_dataset_size(const HyphaGatewayHost* host, uint64_t id);
/* Incoming route: translate the dataset into one message and publish it. */
int32_t hypha_gateway_endpoint_publish(
    HyphaGatewayHost* host, uint64_t id, const uint8_t* dataset, size_t size
);
/*
 * Outgoing route: the dataset of the newest bus message, valid until the next call into
 * the gateway. OK, or WAITING, STALE or STAGNANT while the bus input is not usable.
 */
int32_t hypha_gateway_endpoint_output(
    HyphaGatewayHost* host, uint64_t id, const uint8_t** dataset, size_t* size
);
/* Outgoing route: drop the cached dataset, so output waits for a new message. */
void hypha_gateway_endpoint_invalidate(HyphaGatewayHost* host, uint64_t id);
/* Add one to a counter of the route: HYPHA_GATEWAY_COUNT_*. */
void hypha_gateway_endpoint_count(HyphaGatewayHost* host, uint64_t id, uint32_t counter);
/* The counters of the route. False for an unknown id. */
bool hypha_gateway_endpoint_counters(
    const HyphaGatewayHost* host, uint64_t id, HyphaGatewayCounters* counters
);

/* --- The tables an adapter fills ------------------------------------------------- */

/*
 * A bridge of a custom transport. `self` is the adapter's own; the gateway passes it back
 * and calls destroy once. No function may be null.
 */
typedef struct HyphaGatewayBridge
{
    void* self;
    /* Open the fieldbus side of the route and hypha_gateway_endpoint_open() it. */
    int32_t (*add)(
        void*                    self,
        HyphaGatewayHost*        host,
        const HyphaGatewayRoute* route,
        uint64_t*                id,
        HyphaGatewayReason*      reason
    );
    /* Close the fieldbus side of a route and its endpoint. False for an unknown id. */
    bool (*remove)(void* self, HyphaGatewayHost* host, uint64_t id);
    /* One cycle: fieldbus input to the bus, then bus input to the fieldbus. Never blocks. */
    void (*cycle)(void* self, HyphaGatewayHost* host);
    /* The bridge's health now, written with hypha_gateway_check_set(). */
    void (*health)(void* self, HyphaGatewayCheck* check);
    void (*destroy)(void* self);
} HyphaGatewayBridge;

/* What a TRDP sink holds. */
#define HYPHA_GATEWAY_PD_FRESH 0 /* A telegram arrived within the sink's timeout. */
#define HYPHA_GATEWAY_PD_NO_DATA 1 /* No telegram arrived since the sink opened. */
#define HYPHA_GATEWAY_PD_TIMED_OUT 2 /* The last telegram is older than the timeout. */
#define HYPHA_GATEWAY_PD_CORRUPT 3 /* The stack refused the last telegram. */

/* One PD port. The dataset is opaque to the stack: it must not marshal it. */
typedef struct HyphaGatewayPdPort
{
    uint32_t         com_id;
    HyphaGatewayText ip; /* Destination of a source; source or group of a sink. */
    uint32_t         period_ms; /* Send cycle of a source; receive timeout of a sink. */
    size_t           dataset_size;
} HyphaGatewayPdPort;

typedef struct HyphaGatewayPdReceive
{
    uint8_t  state; /* HYPHA_GATEWAY_PD_* */
    size_t   size; /* The dataset bytes of the telegram, also past the buffer's end. */
    uint32_t sequence; /* The telegram's sequence counter. */
} HyphaGatewayPdReceive;

/* A TRDP process-data stack. open_*, put: HYPHA_GATEWAY_OK or another status and a reason. */
typedef struct HyphaGatewayTrdpDriver
{
    void* self;
    int32_t (*open_sink)(void* self, const HyphaGatewayPdPort* port, HyphaGatewayReason* reason);
    /* A source sends nothing before the first put. */
    int32_t (*open_source)(void* self, const HyphaGatewayPdPort* port, HyphaGatewayReason* reason);
    void (*close)(void* self, uint32_t com_id);
    /* Copy the newest telegram's dataset into the buffer; write no byte past its end. */
    HyphaGatewayPdReceive (*get)(void* self, uint32_t com_id, uint8_t* buffer, size_t size);
    /* Set the dataset the source sends each period from now on. */
    int32_t (*put)(
        void* self, uint32_t com_id, const uint8_t* dataset, size_t size, HyphaGatewayReason* reason
    );
    /* Stop the source sending until the next put: its peers' timeouts fire. */
    void (*stop)(void* self, uint32_t com_id);
    /* The stack's work for one bridge cycle: receive, send, time out. */
    void (*process)(void* self);
    void (*destroy)(void* self);
} HyphaGatewayTrdpDriver;

#define HYPHA_GATEWAY_CAN_OPERATIONAL 0
#define HYPHA_GATEWAY_CAN_FAULT 1 /* Bus-off, a lost node, a stopped stack. */

/* A CANopen stack: Object Dictionary access by index and subindex. */
typedef struct HyphaGatewayCanDriver
{
    void* self;
    int32_t (*open)(void* self, uint8_t node_id, HyphaGatewayReason* reason);
    void (*close)(void* self, uint8_t node_id);
    /* Read all the bytes of the entry into value. */
    int32_t (*read)(
        void*               self,
        uint8_t             node_id,
        uint16_t            index,
        uint8_t             subindex,
        uint8_t*            value,
        size_t              size,
        HyphaGatewayReason* reason
    );
    /* Write the value, little-endian as CANopen stores it. */
    int32_t (*write)(
        void*               self,
        uint8_t             node_id,
        uint16_t            index,
        uint8_t             subindex,
        const uint8_t*      value,
        size_t              size,
        HyphaGatewayReason* reason
    );
    /* HYPHA_GATEWAY_CAN_* */
    uint8_t (*state)(void* self);
    void (*destroy)(void* self);
} HyphaGatewayCanDriver;

#define HYPHA_GATEWAY_BRIDGE_CUSTOM 0 /* create_bridge makes the bridge of `kind`. */
#define HYPHA_GATEWAY_BRIDGE_UDP 1 /* The built-in UDP bridge, kind "udp". No create. */
#define HYPHA_GATEWAY_BRIDGE_TRDP 2 /* The built-in TRDP bridge over create_trdp. */
#define HYPHA_GATEWAY_BRIDGE_CANOPEN 3 /* The built-in CANopen bridge over create_canopen. */

/*
 * One bridge of a gateway. The gateway calls the create function of its type once per
 * life: again after simulated time went back. It returns HYPHA_GATEWAY_OK and a filled
 * table, or another status and a reason. The other create functions are null.
 */
typedef struct HyphaGatewayBridgeFactory
{
    uint32_t         revision; /* HYPHA_GATEWAY_PLUGIN_REVISION */
    uint32_t         type; /* HYPHA_GATEWAY_BRIDGE_* */
    HyphaGatewayText kind; /* The endpoint.kind of a custom bridge. */
    void*            context;
    int32_t (*create_bridge)(void* context, HyphaGatewayBridge* bridge, HyphaGatewayReason* reason);
    int32_t (*create_trdp)(
        void* context, HyphaGatewayTrdpDriver* driver, HyphaGatewayReason* reason
    );
    int32_t (*create_canopen)(
        void* context, HyphaGatewayCanDriver* driver, HyphaGatewayReason* reason
    );
} HyphaGatewayBridgeFactory;

/*
 * Run a gateway node: `<name> <manifest.toml> [node name]`, with argc and argv as main()
 * got them. Returns the exit code of a node: 0 after a clean stop, 2 for wrong arguments,
 * 78 for a refused manifest, bridge or route, 70 for a failed run or a refusal of the
 * operating system.
 */
int hypha_gateway_run(
    int                              argc,
    const char* const*               argv,
    const char*                      name,
    const HyphaGatewayBridgeFactory* factories,
    size_t                           count
);

#ifdef __cplusplus
}
#endif

#endif /* HYPHA_GATEWAY_PLUGIN_H */
