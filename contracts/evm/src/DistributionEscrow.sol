// SPDX-License-Identifier: MIT
pragma solidity ^0.8.28;

import {IERC20} from "./IERC20.sol";

/// @notice Isolates the 10% distribution budget of every purchase.
/// @dev Confirmed rewards vest after a challenge period. There is no shared pool.
contract DistributionEscrow {
    struct Budget {
        uint256 total;
        uint256 allocated;
        uint256 paid;
        uint256 refunded;
        uint256 rewardPerChunk;
    }

    struct Reward {
        uint256 allocated;
        uint256 paid;
        uint64 claimableAt;
    }

    IERC20 public immutable usdc;
    address public immutable owner;
    uint64 public immutable challengePeriod;
    address public purchaseManager;
    address public disputeManager;

    mapping(bytes32 => Budget) public budgets;
    mapping(bytes32 => mapping(address => Reward)) public rewards;
    /// A product chunk can be rewarded only once within a purchase, even if
    /// different seeders submit the same signed receipt.
    mapping(bytes32 => mapping(bytes32 => bool)) public confirmedChunks;
    mapping(bytes32 => bool) public frozen;
    uint256 private locked;

    event PurchaseFunded(bytes32 indexed purchaseId, uint256 budget, uint256 rewardPerChunk);
    event TransferConfirmed(
        bytes32 indexed purchaseId,
        address indexed seeder,
        uint256 uniqueChunks,
        uint256 reward,
        uint64 claimableAt
    );
    event RewardPaid(bytes32 indexed purchaseId, address indexed seeder, uint256 amount);
    event PurchaseFrozen(bytes32 indexed purchaseId);
    event PurchaseUnfrozen(bytes32 indexed purchaseId);
    event RewardCancelled(bytes32 indexed purchaseId, address indexed seeder, uint256 refunded);
    event UnspentRefunded(bytes32 indexed purchaseId, address indexed buyer, uint256 amount);
    event PurchaseManagerConfigured(address purchaseManager);
    event DisputeManagerConfigured(address disputeManager);

    error ZeroAddress();
    error ZeroAmount();
    error Unauthorized();
    error AlreadyConfigured();
    error BudgetAlreadyExists();
    error BudgetNotFound();
    error BudgetExceeded();
    error PurchaseFrozenError();
    error PurchaseNotFrozen();
    error RewardNotFound();
    error RewardNotClaimable();
    error ReentrantCall();
    error TransferFailed();

    constructor(address usdcAddress, uint64 challengePeriod_) {
        if (usdcAddress == address(0)) revert ZeroAddress();
        usdc = IERC20(usdcAddress);
        owner = msg.sender;
        challengePeriod = challengePeriod_;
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
        emit PurchaseManagerConfigured(manager);
    }

    function setDisputeManager(address manager) external {
        if (msg.sender != owner) revert Unauthorized();
        if (manager == address(0)) revert ZeroAddress();
        if (disputeManager != address(0)) revert AlreadyConfigured();
        disputeManager = manager;
        emit DisputeManagerConfigured(manager);
    }

    function fund(
        bytes32 purchaseId,
        uint256 amount,
        uint256 rewardPerChunk
    ) external onlyPurchaseManager {
        if (budgets[purchaseId].total != 0) revert BudgetAlreadyExists();
        if (amount == 0 || rewardPerChunk == 0) revert ZeroAmount();
        budgets[purchaseId] = Budget({
            total: amount,
            allocated: 0,
            paid: 0,
            refunded: 0,
            rewardPerChunk: rewardPerChunk
        });
        emit PurchaseFunded(purchaseId, amount, rewardPerChunk);
    }

    function recordTransfer(
        bytes32 purchaseId,
        address seeder,
        bytes32[] calldata chunkHashes
    ) external onlyPurchaseManager {
        Budget storage budget = budgets[purchaseId];
        if (budget.total == 0) revert BudgetNotFound();
        if (frozen[purchaseId]) revert PurchaseFrozenError();

        uint256 uniqueChunks;
        for (uint256 i; i < chunkHashes.length; ++i) {
            bytes32 chunkHash = chunkHashes[i];
            if (chunkHash == bytes32(0) || confirmedChunks[purchaseId][chunkHash]) continue;
            confirmedChunks[purchaseId][chunkHash] = true;
            ++uniqueChunks;
        }
        if (uniqueChunks == 0) return;

        uint256 reward = uniqueChunks * budget.rewardPerChunk;
        if (reward > budget.total - budget.allocated - budget.refunded) revert BudgetExceeded();
        budget.allocated += reward;

        Reward storage seederReward = rewards[purchaseId][seeder];
        seederReward.allocated += reward;
        uint64 claimableAt = uint64(block.timestamp + challengePeriod);
        if (claimableAt > seederReward.claimableAt) seederReward.claimableAt = claimableAt;
        emit TransferConfirmed(purchaseId, seeder, uniqueChunks, reward, seederReward.claimableAt);
    }

    function claim(bytes32 purchaseId, address seeder) external nonReentrant {
        _claim(purchaseId, seeder);
    }

    error InvalidBatch();

    /// @notice Atomically pay a periodically assembled set of matured rewards.
    /// Any invalid item reverts the whole batch, preventing partial local/chain state.
    function claimBatch(
        bytes32[] calldata purchaseIds,
        address[] calldata seeders
    ) external nonReentrant {
        if (purchaseIds.length != seeders.length) revert InvalidBatch();
        for (uint256 i; i < purchaseIds.length; ++i) {
            _claim(purchaseIds[i], seeders[i]);
        }
    }

    function _claim(bytes32 purchaseId, address seeder) private {
        Budget storage budget = budgets[purchaseId];
        if (budget.total == 0) revert BudgetNotFound();
        if (frozen[purchaseId]) revert PurchaseFrozenError();
        Reward storage reward = rewards[purchaseId][seeder];
        uint256 amount = reward.allocated - reward.paid;
        if (amount == 0) revert RewardNotFound();
        if (block.timestamp < reward.claimableAt) revert RewardNotClaimable();

        reward.paid += amount;
        budget.paid += amount;
        _transfer(seeder, amount);
        emit RewardPaid(purchaseId, seeder, amount);
    }

    function freezePurchase(bytes32 purchaseId) external onlyDisputeManager {
        if (budgets[purchaseId].total == 0) revert BudgetNotFound();
        if (frozen[purchaseId]) revert PurchaseFrozenError();
        frozen[purchaseId] = true;
        emit PurchaseFrozen(purchaseId);
    }

    function unfreezePurchase(bytes32 purchaseId) external onlyDisputeManager {
        if (!frozen[purchaseId]) revert PurchaseNotFrozen();
        frozen[purchaseId] = false;
        emit PurchaseUnfrozen(purchaseId);
    }

    /// @dev Cancels only an unpaid, challenged seeder reward. Paid rewards cannot be clawed back.
    function cancelPendingReward(
        bytes32 purchaseId,
        address seeder,
        address buyer
    ) external onlyDisputeManager nonReentrant {
        if (!frozen[purchaseId]) revert PurchaseNotFrozen();
        Budget storage budget = budgets[purchaseId];
        Reward storage reward = rewards[purchaseId][seeder];
        uint256 amount = reward.allocated - reward.paid;
        if (amount == 0) revert RewardNotFound();

        reward.allocated -= amount;
        budget.allocated -= amount;
        budget.refunded += amount;
        _transfer(buyer, amount);
        emit RewardCancelled(purchaseId, seeder, amount);
    }

    /// @dev Refunds only funds not allocated to confirmed seeder transfers.
    function refundUnspent(
        bytes32 purchaseId,
        address buyer
    ) external onlyDisputeManager nonReentrant returns (uint256 amount) {
        if (!frozen[purchaseId]) revert PurchaseNotFrozen();
        Budget storage budget = budgets[purchaseId];
        amount = budget.total - budget.allocated - budget.refunded;
        budget.refunded += amount;
        if (amount != 0) _transfer(buyer, amount);
        emit UnspentRefunded(purchaseId, buyer, amount);
    }

    function availableBudget(bytes32 purchaseId) external view returns (uint256) {
        Budget memory budget = budgets[purchaseId];
        return budget.total - budget.allocated - budget.refunded;
    }

    function pendingReward(bytes32 purchaseId, address seeder) external view returns (uint256) {
        Reward memory reward = rewards[purchaseId][seeder];
        return reward.allocated - reward.paid;
    }

    function _transfer(address to, uint256 amount) private {
        (bool ok, bytes memory data) = address(usdc).call(
            abi.encodeWithSelector(IERC20.transfer.selector, to, amount)
        );
        if (!ok || (data.length != 0 && abi.decode(data, (bool)) != true)) revert TransferFailed();
    }
}
