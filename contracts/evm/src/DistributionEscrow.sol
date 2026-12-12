// SPDX-License-Identifier: MIT
pragma solidity ^0.8.28;

import {IERC20} from "./IERC20.sol";

struct SeederShare {
    address account;
    uint64 confirmedBytes;
}

/// @notice Isolates each purchase budget and settles one immutable aggregate report.
contract DistributionEscrow {
    enum State { Active, Settled, Cancelled }

    struct Budget {
        uint256 total;
        uint256 paid;
        uint256 refunded;
        address buyer;
        uint64 contentSize;
        uint64 confirmedBytes;
        bytes32 reportRoot;
        State state;
    }

    IERC20 public immutable usdc;
    address public immutable owner;
    address public purchaseManager;
    address public disputeManager;

    mapping(bytes32 => Budget) public budgets;
    mapping(bytes32 => bool) public frozen;
    uint256 private locked;

    event PurchaseFunded(bytes32 indexed purchaseId, uint256 budget, address buyer, uint64 contentSize);
    event SettlementFinalized(
        bytes32 indexed purchaseId,
        bytes32 indexed reportRoot,
        uint64 confirmedBytes,
        uint256 paid,
        uint256 refunded
    );
    event RewardPaid(bytes32 indexed purchaseId, address indexed seeder, uint64 bytesConfirmed, uint256 amount);
    event PurchaseFrozen(bytes32 indexed purchaseId);
    event PurchaseUnfrozen(bytes32 indexed purchaseId);
    event PurchaseCancelled(bytes32 indexed purchaseId, address indexed buyer, uint256 amount);

    error ZeroAddress();
    error ZeroAmount();
    error Unauthorized();
    error AlreadyConfigured();
    error BudgetAlreadyExists();
    error BudgetNotFound();
    error BudgetExceeded();
    error PurchaseFrozenError();
    error PurchaseNotFrozen();
    error PurchaseFinalized();
    error ReentrantCall();
    error TransferFailed();
    error InvalidBatch();

    constructor(address usdcAddress, uint64) {
        if (usdcAddress == address(0)) revert ZeroAddress();
        usdc = IERC20(usdcAddress);
        owner = msg.sender;
    }

    modifier onlyPurchaseManager() {
        if (msg.sender != purchaseManager) revert Unauthorized();
        _;
    }

    modifier onlyDisputeManager() {
        if (msg.sender != disputeManager) revert Unauthorized();
        _;
    }

    modifier nonReentrant() {
        if (locked != 0) revert ReentrantCall();
        locked = 1;
        _;
        locked = 0;
    }

    function setPurchaseManager(address manager) external {
        if (msg.sender != owner) revert Unauthorized();
        if (manager == address(0)) revert ZeroAddress();
        if (purchaseManager != address(0)) revert AlreadyConfigured();
        purchaseManager = manager;
    }

    function setDisputeManager(address manager) external {
        if (msg.sender != owner) revert Unauthorized();
        if (manager == address(0)) revert ZeroAddress();
        if (disputeManager != address(0)) revert AlreadyConfigured();
        disputeManager = manager;
    }

    function fund(bytes32 purchaseId, uint256 amount, address buyer, uint64 contentSize)
        external
        onlyPurchaseManager
    {
        if (budgets[purchaseId].total != 0) revert BudgetAlreadyExists();
        if (amount == 0 || contentSize == 0) revert ZeroAmount();
        if (buyer == address(0)) revert ZeroAddress();
        budgets[purchaseId] = Budget({
            total: amount,
            paid: 0,
            refunded: 0,
            buyer: buyer,
            contentSize: contentSize,
            confirmedBytes: 0,
            reportRoot: bytes32(0),
            state: State.Active
        });
        emit PurchaseFunded(purchaseId, amount, buyer, contentSize);
    }

    function settle(
        bytes32 purchaseId,
        bytes32 reportRoot,
        uint64 confirmedBytes,
        bool completed,
        address buyer,
        uint64 contentSize,
        SeederShare[] calldata shares
    ) external onlyPurchaseManager nonReentrant returns (uint256 refund) {
        Budget storage budget = budgets[purchaseId];
        if (budget.total == 0) revert BudgetNotFound();
        if (budget.state != State.Active) revert PurchaseFinalized();
        if (frozen[purchaseId]) revert PurchaseFrozenError();
        if (buyer != budget.buyer || contentSize != budget.contentSize) revert InvalidBatch();
        if (reportRoot == bytes32(0) || confirmedBytes == 0 || confirmedBytes > contentSize) revert InvalidBatch();
        if (completed && confirmedBytes != contentSize) revert InvalidBatch();
        if (shares.length == 0 || shares.length > 16) revert InvalidBatch();

        uint256 totalBytes;
        for (uint256 i; i < shares.length; ++i) {
            if (shares[i].account == address(0) || shares[i].account == buyer || shares[i].confirmedBytes == 0) {
                revert InvalidBatch();
            }
            for (uint256 j; j < i; ++j) {
                if (shares[j].account == shares[i].account) revert InvalidBatch();
            }
            totalBytes += shares[i].confirmedBytes;
        }
        if (totalBytes != confirmedBytes) revert InvalidBatch();
        uint256 distributable = completed ? budget.total : budget.total * confirmedBytes / contentSize;
        uint256 allocated;
        for (uint256 i; i < shares.length; ++i) {
            uint256 amount = distributable * shares[i].confirmedBytes / confirmedBytes;
            if (amount == 0) revert ZeroAmount();
            allocated += amount;
        }
        if (allocated > distributable || distributable > budget.total) revert BudgetExceeded();
        refund = budget.total - allocated;

        budget.state = State.Settled;
        budget.confirmedBytes = confirmedBytes;
        budget.reportRoot = reportRoot;
        budget.paid = allocated;
        budget.refunded = refund;
        for (uint256 i; i < shares.length; ++i) {
            uint256 amount = distributable * shares[i].confirmedBytes / confirmedBytes;
            _transfer(shares[i].account, amount);
            emit RewardPaid(purchaseId, shares[i].account, shares[i].confirmedBytes, amount);
        }
        if (refund != 0) _transfer(buyer, refund);
        emit SettlementFinalized(purchaseId, reportRoot, confirmedBytes, allocated, refund);
    }

    function cancel(bytes32 purchaseId, address buyer)
        external
        onlyPurchaseManager
        nonReentrant
        returns (uint256 amount)
    {
        Budget storage budget = budgets[purchaseId];
        if (budget.total == 0) revert BudgetNotFound();
        if (budget.state != State.Active) revert PurchaseFinalized();
        if (buyer != budget.buyer) revert Unauthorized();
        amount = budget.total - budget.paid - budget.refunded;
        budget.state = State.Cancelled;
        budget.refunded += amount;
        if (amount != 0) _transfer(buyer, amount);
        emit PurchaseCancelled(purchaseId, buyer, amount);
    }

    function freezePurchase(bytes32 purchaseId) external onlyDisputeManager {
        if (budgets[purchaseId].total == 0) revert BudgetNotFound();
        if (budgets[purchaseId].state != State.Active) revert PurchaseFinalized();
        if (frozen[purchaseId]) revert PurchaseFrozenError();
        frozen[purchaseId] = true;
        emit PurchaseFrozen(purchaseId);
    }

    function resolveDispute(bytes32 purchaseId, address buyer, bool uphold)
        external
        onlyDisputeManager
        nonReentrant
        returns (uint256 amount)
    {
        if (!frozen[purchaseId]) revert PurchaseNotFrozen();
        Budget storage budget = budgets[purchaseId];
        if (budget.state != State.Active) revert PurchaseFinalized();
        if (buyer != budget.buyer) revert Unauthorized();
        if (uphold) {
            amount = budget.total - budget.paid - budget.refunded;
            budget.state = State.Cancelled;
            budget.refunded += amount;
            if (amount != 0) _transfer(buyer, amount);
            emit PurchaseCancelled(purchaseId, buyer, amount);
        }
        delete frozen[purchaseId];
        emit PurchaseUnfrozen(purchaseId);
    }

    function availableBudget(bytes32 purchaseId) external view returns (uint256) {
        Budget memory budget = budgets[purchaseId];
        return budget.total - budget.paid - budget.refunded;
    }

    function _transfer(address to, uint256 amount) private {
        (bool ok, bytes memory data) = address(usdc).call(
            abi.encodeWithSelector(IERC20.transfer.selector, to, amount)
        );
        if (!ok || (data.length != 0 && !abi.decode(data, (bool)))) revert TransferFailed();
    }
}
